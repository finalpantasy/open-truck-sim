//! Builds the graph from the game's files.
//!
//! What is read, and where the knowledge of it comes from:
//! - Map sectors (`map/<map>/sec*.base` and `.aux`): road, prefab, ferry items
//!   and nodes, parsed by `rw_scsmap` (SCS modding wiki map format pages).
//! - Road looks (`def/world/road_look*.sii`): `lanes_left[]`, `lanes_right[]`,
//!   `road_offset`. Lanes are 4.5 m wide (ts-map, MIT, `Consts.LaneWidth`);
//!   `lanes_right` run from the road's first node to its second and
//!   `lanes_left` the other way (truckermudgeon/maps, GPL-3.0,
//!   `generator/graph/graph.ts`). The sideways position of each lane is not
//!   stated by either project; the formula in [`lane_offset`] was fitted to
//!   where prefab curves start and end (`wts-nav probe` prints that fit).
//! - Road center lines: cubic Hermite through both nodes, tangents the node
//!   directions times the chord (ts-map). Prefab curves: the same construction
//!   between the curve's ends (truckermudgeon/maps `libs/base/geom.ts`).
//! - Prefab descriptors (`.ppd`): curves, their `next` lists, and each node's
//!   `input_lanes` (curves that start there) and `output_lanes` (curves that
//!   end there); descriptor node `i` is map node `(i - origin) mod n`
//!   (truckermudgeon/maps `graph.ts`, SCS Blender Tools `exp/pip/node.py`).
//! - Left-hand traffic: road item header flag bit 15; train instead of ferry:
//!   ferry item header flag bit 0; a node's country ids: flag bytes 1 and 2
//!   (facts from the map-docs wiki; ts-map reads the same ferry bit).
//! - Node links: each map node stores the item on its backward and forward side
//!   (`backward_item_uid`, `forward_item_uid`; SCS modding wiki map format pages,
//!   same fields in ts-map and truckermudgeon/maps); a lane end is unlinked when
//!   the side that is not its own item is 0 ([`nlink`]).
//! - Ferry links: `def/ferry/connection/*.sii`, units `conn.<from>.<to>`.
//! - Speed limits: `def/country/<name>/speed_limits.sii`, class chosen from
//!   the lane type name (order of the substring tests from truckermudgeon/maps
//!   `roads.ts`, GPL-3.0).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;

use anyhow::{Context, Result, bail};
use wts_formats::defs::{definitions, units};
use wts_formats::map::files::Sector;
use wts_formats::map::kdop::node_position;
use wts_formats::map::{Item, ItemData, Node};
use wts_formats::ppd;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;

use crate::{CELL_SIZE, CELLS, Cell, Edge, Graph, ItemInfo, LookInfo, NONE, SECTOR_SIZE, SectorInfo, Seg, eflag, kind, link, nlink};

/// Lane width in meters (ts-map `Consts.LaneWidth`).
pub const LANE_WIDTH: f64 = 4.5;
/// A lane end and a lane start closer than this are one lane continuing.
const STRICT_LINK_M: f64 = 2.25;
/// A lane with no continuation takes the nearest start within this distance.
const LOOSE_LINK_M: f64 = 7.0;
/// Longest centerline segment, so a segment touches few grid cells.
const MAX_SEGMENT_M: f64 = 40.0;
/// A ferry port with no linked prefab lane takes the nearest lane within this.
const PORT_REACH_M: f64 = 300.0;
/// Road item header flag: left-hand traffic.
pub(crate) const ROAD_LEFT_HAND: u32 = 1 << 15;
/// Ferry item header flag: the link is a train.
const FERRY_IS_TRAIN: u32 = 1;

pub(crate) type P3 = [f64; 3];

pub(crate) fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub(crate) fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(crate) fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub(crate) fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(crate) fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P3) -> P3 {
    let l = norm(a);
    if l > 1e-9 { mul(a, 1.0 / l) } else { [0.0, 0.0, -1.0] }
}
/// Level unit vector to the right of a direction of travel (north is -Z, east +X).
fn right_of(t: P3) -> P3 {
    let l = t[0].hypot(t[2]);
    if l > 1e-9 { [-t[2] / l, 0.0, t[0] / l] } else { [1.0, 0.0, 0.0] }
}
pub(crate) fn q64(q: [f32; 4]) -> [f64; 4] {
    q.map(f64::from)
}
/// Quaternion product, scalar part first.
pub(crate) fn qmul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
        a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
        a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
        a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
    ]
}
pub(crate) fn qrot(q: [f64; 4], v: P3) -> P3 {
    let axis = [q[1], q[2], q[3]];
    let cross = |a: P3, b: P3| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let t = mul(cross(axis, v), 2.0);
    let u = cross(axis, t);
    [v[0] + q[0] * t[0] + u[0], v[1] + q[0] * t[1] + u[1], v[2] + q[0] * t[2] + u[2]]
}
pub(crate) const FORWARD: P3 = [0.0, 0.0, -1.0];

/// Position and tangent of the cubic Hermite curve at `t`.
pub(crate) fn hermite(p0: P3, m0: P3, p1: P3, m1: P3, t: f64) -> (P3, P3) {
    let (t2, t3) = (t * t, t * t * t);
    let at = [0, 1, 2].map(|i| (2.0 * t3 - 3.0 * t2 + 1.0) * p0[i] + (t3 - 2.0 * t2 + t) * m0[i] + (-2.0 * t3 + 3.0 * t2) * p1[i] + (t3 - t2) * m1[i]);
    let tan = [0, 1, 2].map(|i| (6.0 * t2 - 6.0 * t) * p0[i] + (3.0 * t2 - 4.0 * t + 1.0) * m0[i] + (-6.0 * t2 + 6.0 * t) * p1[i] + (3.0 * t2 - 2.0 * t) * m1[i]);
    (at, tan)
}

/// Segments for a curve that leaves along `d0`, arrives along `d1` and spans `chord`.
fn segment_count(d0: P3, d1: P3, chord: P3, degrees_per_segment: f64, max: usize) -> usize {
    let c = unit(chord);
    let angle = |a: P3, b: P3| dot(a, b).clamp(-1.0, 1.0).acos().to_degrees();
    let turn = angle(unit(d0), c) + angle(c, unit(d1));
    let by_turn = if turn < 0.5 { 1 } else { (turn / degrees_per_segment).ceil() as usize };
    let by_length = (norm(chord) / MAX_SEGMENT_M).ceil() as usize;
    by_turn.max(by_length).clamp(1, max.max(by_length))
}

/// Sideways position of a lane's center in the frame of the road's first node
/// to second node direction, positive to the right, for right-hand traffic.
/// `side` is 1 for `lanes_right` and -1 for `lanes_left`; `index` counts from
/// the center line; `same_side` is how many lanes that side has and `two_way`
/// whether the other side has any. Left-hand roads mirror the result.
///
/// Fitted to prefab curve ends (`wts-nav probe`): on a two-way road the first
/// lane's center is `road_offset` plus half a lane from the node line; a
/// one-way road is laid around the node line with the odd lane on the left.
/// `shift` is the lane's `lane_offsets_*[]` first component when
/// [`APPLY_LANE_SHIFTS`] is on.
pub fn lane_offset(side: f64, index: usize, same_side: usize, two_way: bool, offset: f64, shift: f64) -> f64 {
    let along = LANE_WIDTH * (index as f64 + 0.5) + shift;
    if two_way { side * (offset + along) } else { side * (along - LANE_WIDTH * same_side.div_ceil(2) as f64) }
}

/// Whether the first number of a look's `lane_offsets_left[]` /
/// `lane_offsets_right[]` entries is added to the lane's sideways position.
/// Its meaning is not publicly documented; `wts-nav probe` prints how well
/// the lane model fits prefab curve ends with and without it.
pub const APPLY_LANE_SHIFTS: bool = true;

impl Look {
    /// Sideways positions of the lanes: (first-to-second, second-to-first).
    fn lanes(&self, left_hand: bool, shifts: bool) -> (Vec<f64>, Vec<f64>) {
        let two_way = !self.left.is_empty() && !self.right.is_empty();
        let mirror = if left_hand { -1.0 } else { 1.0 };
        let side = |s: f64, n: usize, sh: &[f64]| (0..n).map(|i| mirror * lane_offset(s, i, n, two_way, self.offset, if shifts { sh.get(i).copied().unwrap_or(0.0) } else { 0.0 })).collect::<Vec<f64>>();
        (side(1.0, self.right.len(), &self.shift_right), side(-1.0, self.left.len(), &self.shift_left))
    }
}

/// Spec route-advisor.md 1.5: a map item whose node 0 carries flag bit 25 (`0x02000000`) is slow-time.
pub fn slow_time(node0_flags: u32) -> bool {
    node0_flags & 1 << 25 != 0
}

pub(crate) struct RawNode {
    pub(crate) uid: u64,
    pub(crate) pos: P3,
    pub(crate) rot: [f32; 4],
    pub(crate) back: u64,
    pub(crate) fwd: u64,
    pub(crate) flags: u32,
}
pub(crate) struct RawRoad {
    pub(crate) uid: u64,
    pub(crate) kdop: [f32; 10],
    pub(crate) hflags: u32,
    pub(crate) rflags: u32,
    pub(crate) look: u64,
    pub(crate) n0: u64,
    pub(crate) n1: u64,
    /// `right_lanes_variant` and `left_lanes_variant` tokens (0 = none); read by the GPS graph only.
    pub(crate) rvar: u64,
    pub(crate) lvar: u64,
    /// Template variant tokens (0 = none) and the item's stored `length` (14.2).
    pub(crate) rtv: u64,
    pub(crate) ltv: u64,
    pub(crate) length: f32,
}
pub(crate) struct RawPrefab {
    pub(crate) uid: u64,
    pub(crate) kdop: [f32; 10],
    pub(crate) hflags: u32,
    pub(crate) model: u64,
    pub(crate) nodes: Vec<u64>,
    pub(crate) origin: u16,
    pub(crate) profile: u64,
}
pub(crate) struct RawFerry {
    pub(crate) uid: u64,
    pub(crate) kdop: [f32; 10],
    pub(crate) hflags: u32,
    pub(crate) port: u64,
    pub(crate) prefab: u64,
    pub(crate) node: u64,
}
#[derive(Default)]
pub(crate) struct Raw {
    pub(crate) nodes: Vec<RawNode>,
    pub(crate) roads: Vec<RawRoad>,
    pub(crate) prefabs: Vec<RawPrefab>,
    pub(crate) ferries: Vec<RawFerry>,
    /// City areas: (city token, node).
    pub(crate) cities: Vec<(u64, u64)>,
    /// Map overlay items (road shields and the like): (look token, node, item flag word), in the order the files store them.
    pub(crate) overlays: Vec<(u64, u64, u32)>,
    pub(crate) sectors: usize,
}

fn collect(items: &[Item], nodes: &[Node], out: &mut Raw) {
    out.nodes.extend(nodes.iter().map(|n| RawNode { uid: n.uid, pos: node_position(n), rot: n.rotation, back: n.backward_item_uid, fwd: n.forward_item_uid, flags: n.flags }));
    for item in items {
        let (uid, hflags) = (item.header.uid, item.header.flags);
        let kdop = [item.header.kdop.minimums, item.header.kdop.maximums].concat().try_into().unwrap_or([0.0; 10]);
        match &item.data {
            ItemData::Road(r) => out.roads.push(RawRoad { uid, kdop, hflags, rflags: r.road_flags, look: r.road_look.0, n0: r.node0_uid, n1: r.node1_uid, rvar: r.right_lanes_variant.0, lvar: r.left_lanes_variant.0, rtv: r.right_template_variant.0, ltv: r.left_template_variant.0, length: r.length }),
            ItemData::Prefab(p) => out.prefabs.push(RawPrefab { uid, kdop, hflags, model: p.head.model.0, nodes: p.head.node_uids.clone(), origin: p.head.origin_index, profile: p.semaphore_profile.0 }),
            ItemData::Ferry(f) => out.ferries.push(RawFerry { uid, kdop, hflags, port: f.port.0, prefab: f.prefab_uid, node: f.node_uid }),
            ItemData::City(c) => out.cities.push((c.city.0, c.node_uid)),
            ItemData::MapOverlay(m) => out.overlays.push((m.look.0, m.node_uid, hflags)),
            ItemData::Compound(c) => collect(&c.items, &c.nodes, out),
            _ => {}
        }
    }
}

/// The map folder with the most sector files (`usa` or `europe` in a stock install).
pub fn map_name(vfs: &Vfs) -> Result<String> {
    // A map mod names its map (`ots --map-mod DIR --map NAME`, docs/testmap.md).
    if let Ok(map) = std::env::var("OTS_MAP") {
        return Ok(map);
    }
    let (_, dirs) = vfs.list("map");
    dirs.into_iter()
        .map(|d| (vfs.list(&format!("map/{d}")).0.iter().filter(|f| f.ends_with(".base")).count(), d))
        .filter(|(n, _)| *n > 0)
        .max()
        .map(|(_, d)| d)
        .context("no map with sector files in the game's archives")
}

pub(crate) fn load_raw(vfs: &Vfs, jobs: &Jobs, map: &str) -> Result<Raw> {
    wts_trace::zone!("nav load sectors");
    let (files, _) = vfs.list(&format!("map/{map}"));
    let stems: Vec<String> = files.iter().filter_map(|f| f.strip_suffix(".base")).map(str::to_string).collect();
    if stems.is_empty() {
        bail!("map '{map}' has no sectors");
    }
    let parts = jobs.map(&stems, 1, &|stem| -> Result<Raw> {
        wts_trace::span!("nav load sector");
        let mut out = Raw::default();
        let path = format!("map/{map}/{stem}.base");
        let base = Sector::parse(&vfs.read(&path)?).map_err(|e| anyhow::anyhow!("{path}: {e}"))?;
        collect(&base.items, &base.nodes, &mut out);
        if let Ok(bytes) = vfs.read(&format!("map/{map}/{stem}.aux"))
            && let Ok(aux) = Sector::parse(&bytes) {
                collect(&aux.items, &aux.nodes, &mut out);
            }
        Ok(out)
    });
    let mut raw = Raw::default();
    for p in parts {
        let p = p?;
        raw.nodes.extend(p.nodes);
        raw.roads.extend(p.roads);
        raw.prefabs.extend(p.prefabs);
        raw.ferries.extend(p.ferries);
        raw.cities.extend(p.cities);
        raw.overlays.extend(p.overlays);
        raw.sectors += 1;
    }
    Ok(raw)
}

#[derive(Default)]
struct Names {
    list: Vec<String>,
    index: HashMap<String, u32>,
}
impl Names {
    fn id(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.index.get(s) {
            return i;
        }
        let i = self.list.len() as u32;
        self.list.push(s.to_string());
        self.index.insert(s.to_string(), i);
        i
    }
    fn id16(&mut self, s: &str) -> u16 {
        self.id(s).min(u32::from(u16::MAX) - 1) as u16
    }
}

struct Look {
    index: u16,
    left: Vec<u16>,
    right: Vec<u16>,
    offset: f64,
    /// First number of each `lane_offsets_left[]` / `lane_offsets_right[]`.
    shift_left: Vec<f64>,
    shift_right: Vec<f64>,
}

struct PrefabDef {
    name: u16,
    desc: ppd::Descriptor,
    /// Per curve: semaphore slot and traffic rule name index.
    extras: Vec<(i8, u16)>,
    /// 1 when curve rotations face -Z, -1 when they face +Z.
    facing: f64,
}

/// Speed class of a lane type name; the order of the tests follows
/// truckermudgeon/maps `roads.ts` (`getLaneSpeedClass`).
pub fn speed_class(lane_type: &str) -> &'static str {
    for class in ["freeway", "motorway", "expressway", "divided", "slow_road"] {
        if lane_type.contains(class) {
            return if class == "divided" { "divided_road" } else { class };
        }
    }
    "local_road"
}

/// Whether road vehicles drive on a lane of this type.
fn road_lane(lane_type: &str) -> bool {
    lane_type.starts_with("traffic_lane.road")
}

/// Speed limits by country id and speed class, km/h: (car, truck).
#[derive(Default)]
struct Limits {
    by_country: HashMap<(u8, String), (u8, u8)>,
    countries: usize,
}

fn load_limits(vfs: &Vfs, miles: bool) -> Limits {
    let mut out = Limits::default();
    let (files, _) = vfs.list("def/country");
    let to_kph = |v: f64| if miles { (v * 1.609344).round() } else { v }.clamp(0.0, 255.0) as u8;
    for f in files.iter().filter(|f| f.ends_with(".sii") || f.ends_with(".sui")) {
        let stem = f.rsplit_once('.').map_or(f.as_str(), |x| x.0);
        let Some(id) = units(vfs, &format!("def/country/{f}")).iter().find_map(|u| u.get("country_id").and_then(|v| v.trim().parse::<u32>().ok())) else { continue };
        let mut any = false;
        for u in units(vfs, &format!("def/country/{stem}/speed_limits.sii")) {
            let truck = u.name.ends_with(".truck");
            if !truck && !u.name.ends_with(".car") {
                continue;
            }
            let classes: Vec<&str> = u.all("lane_speed_class").collect();
            let limits: Vec<f64> = u.all("limit").filter_map(|v| v.trim().parse().ok()).collect();
            for (c, l) in classes.iter().zip(&limits) {
                let slot = out.by_country.entry((id as u8, c.to_string())).or_insert((0, 0));
                if truck {
                    slot.1 = to_kph(*l);
                } else {
                    slot.0 = to_kph(*l);
                }
                any = true;
            }
        }
        if any {
            out.countries += 1;
        }
    }
    out
}

/// An edge before ids are final. Points are world positions.
struct PEdge {
    pt0: u32,
    npt: u16,
    kind: u8,
    flags: u16,
    item: u32,
    def: u16,
    lane_type: u16,
    traffic_rule: u16,
    lane: i16,
    curve_flags: u32,
    semaphore: i8,
    country: u8,
    length: f32,
    start_node: u32,
    end_node: u32,
    /// Road lanes: sideways position in the lane's own direction of travel.
    lat: f32,
    /// Item curve length (see [`Graph::curve_len`]); 0 for the lane length.
    curve_len: f32,
    /// [`crate::mflag`] bits of the lane's item.
    mflags: u8,
    /// Prefab curves: slot position + 1 in the start node's input slots and the end node's output slots (0 = none; only slots 0 to 5 count).
    slot: [u8; 2],
}

#[derive(Default)]
struct Chunk {
    edges: Vec<PEdge>,
    pts: Vec<P3>,
    /// (from, to, link kind), indices into this chunk's edges.
    links: Vec<(u32, u32, u32)>,
    no_look: usize,
    no_desc: usize,
    no_node: usize,
    /// Prefabs placed by another origin node than the item states, and those no origin fits.
    origin_refit: usize,
    origin_misfit: usize,
    /// Sum and count of |polyline length / stored length - 1| over prefab curves.
    length_error: (f64, usize),
    /// Prefab exit points placed in world space.
    exits: Vec<crate::Exit>,
    /// Prefab map-point strokes and polygons (`first` indexes this chunk's `map_poly_pts`).
    map_lines: Vec<crate::MapLine>,
    map_polys: Vec<crate::MapPoly>,
    map_poly_pts: Vec<[f64; 2]>,
}

struct Ctx<'a> {
    node_index: &'a HashMap<u64, u32>,
    /// Road item uid to the graph index of its look (the map's auto-size rule, gps-map-draw.md P2).
    road_look: &'a HashMap<u64, u16>,
    nodes: &'a [RawNode],
    looks: &'a HashMap<u64, Look>,
    prefabs: &'a HashMap<u64, PrefabDef>,
    lane_ok: &'a [bool],
}

fn push_edge(out: &mut Chunk, pts: &[P3], mut e: PEdge) {
    e.pt0 = out.pts.len() as u32;
    e.npt = pts.len() as u16;
    e.length = pts.windows(2).map(|w| norm(sub(w[1], w[0]))).sum::<f64>() as f32;
    out.pts.extend_from_slice(pts);
    out.edges.push(e);
}

fn blank(kind: u8, item: u32) -> PEdge {
    PEdge { pt0: 0, npt: 0, kind, flags: 0, item, def: u16::MAX, lane_type: u16::MAX, traffic_rule: u16::MAX, lane: 0, curve_flags: 0, semaphore: -1, country: 0, length: 0.0, start_node: NONE, end_node: NONE, lat: 0.0, curve_len: 0.0, mflags: 0, slot: [0; 2] }
}

fn gen_road(ctx: &Ctx, r: &RawRoad, item: u32, out: &mut Chunk) {
    let (Some(&a), Some(&b)) = (ctx.node_index.get(&r.n0), ctx.node_index.get(&r.n1)) else {
        out.no_node += 1;
        return;
    };
    let Some(look) = ctx.looks.get(&r.look) else {
        out.no_look += 1;
        return;
    };
    let (na, nb) = (&ctx.nodes[a as usize], &ctx.nodes[b as usize]);
    let chord = sub(nb.pos, na.pos);
    let len = norm(chord);
    if len < 0.05 {
        return;
    }
    let (d0, d1) = (qrot(q64(na.rot), FORWARD), qrot(q64(nb.rot), FORWARD));
    let (m0, m1) = (mul(d0, len), mul(d1, len));
    let n = segment_count(d0, d1, chord, 6.0, 16);
    let centre: Vec<P3> = (0..=64).map(|k| hermite(na.pos, m0, nb.pos, m1, f64::from(k) / 64.0).0).collect();
    let centre = centre.windows(2).map(|w| norm(sub(w[1], w[0]))).sum::<f64>() as f32;
    let left_hand = r.hflags & ROAD_LEFT_HAND != 0;
    let one_way = look.left.is_empty() || look.right.is_empty();
    let first = out.edges.len();
    let mut pts: Vec<P3> = Vec::with_capacity(n + 1);
    let (lat_right, lat_left) = look.lanes(left_hand, APPLY_LANE_SHIFTS);
    for (side, lanes, lats) in [(1.0, &look.right, &lat_right), (-1.0, &look.left, &lat_left)] {
        for (i, &lane_type) in lanes.iter().enumerate() {
            let lat = lats[i];
            pts.clear();
            for k in 0..=n {
                let (c, tan) = hermite(na.pos, m0, nb.pos, m1, k as f64 / n as f64);
                pts.push(add(c, mul(right_of(tan), lat)));
            }
            let reverse = side < 0.0;
            if reverse {
                pts.reverse();
            }
            let mut e = blank(kind::ROAD, item);
            e.flags = if reverse { eflag::REVERSE } else { 0 } | if left_hand { eflag::LEFT_HAND } else { 0 } | if one_way { eflag::ONE_WAY } else { 0 } | if ctx.lane_ok[usize::from(lane_type)] { 0 } else { eflag::NOT_ROAD_LANE };
            e.def = look.index;
            e.lane_type = lane_type;
            e.lane = i as i16;
            (e.start_node, e.end_node) = if reverse { (b, a) } else { (a, b) };
            // Country of the node the lane starts at, on the side the lane is on.
            let start = if reverse { nb } else { na };
            e.country = if reverse { (start.flags >> 16) as u8 } else { (start.flags >> 8) as u8 };
            e.lat = if reverse { -lat } else { lat } as f32;
            e.curve_len = centre;
            push_edge(out, &pts, e);
        }
    }
    // Neighbor lanes of the same direction.
    let made = first..out.edges.len();
    for x in made.clone() {
        for y in made.clone() {
            let (ex, ey) = (&out.edges[x], &out.edges[y]);
            if x == y || (ex.flags ^ ey.flags) & eflag::REVERSE != 0 || (ex.flags | ey.flags) & eflag::NOT_ROAD_LANE != 0 {
                continue;
            }
            let gap = ey.lat - ex.lat;
            if gap.abs() < (LANE_WIDTH * 1.5) as f32 && gap.abs() > 0.1 {
                out.links.push((x as u32, y as u32, if gap > 0.0 { link::CHANGE_RIGHT } else { link::CHANGE_LEFT }));
            }
        }
    }
}

fn gen_prefab(ctx: &Ctx, p: &RawPrefab, item: u32, out: &mut Chunk) {
    let Some(def) = ctx.prefabs.get(&p.model) else {
        out.no_desc += 1;
        return;
    };
    let n = def.desc.nodes.len();
    // A prefab with no curves is still placed: its exit points count (11.9).
    if n == 0 {
        return;
    }
    let (Some(origin), Some(&node0)) = (def.desc.nodes.get(usize::from(p.origin)), p.nodes.first().and_then(|u| ctx.node_index.get(u))) else {
        out.no_node += 1;
        return;
    };
    // Placement: the item's first node is the descriptor's origin node (as
    // `wts-world` places the prefab model).
    let node = &ctx.nodes[node0 as usize];
    let _ = origin;
    // The transform that puts descriptor node `o` on the item's first map
    // node, and how far the worst other node then lands from its map node.
    let place = |o: usize| -> ([f64; 4], P3, f64) {
        let origin = &def.desc.nodes[o];
        let dir = origin.direction.map(f64::from);
        let yaw = (-dir[0]).atan2(-dir[2]);
        let rot = qmul(q64(node.rot), [(-yaw * 0.5).cos(), 0.0, (-yaw * 0.5).sin(), 0.0]);
        let at = sub(node.pos, qrot(rot, origin.position.map(f64::from)));
        let mut worst = 0.0f64;
        for (ni, pn) in def.desc.nodes.iter().enumerate() {
            let slot = (ni + n - o) % n;
            if let Some(&mi) = p.nodes.get(slot).and_then(|u| ctx.node_index.get(u)) {
                worst = worst.max(norm(sub(add(at, qrot(rot, pn.position.map(f64::from))), ctx.nodes[mi as usize].pos)));
            }
        }
        (rot, at, worst)
    };
    let stated = usize::from(p.origin) % n;
    let (mut origin_used, (mut rot, mut at, mut worst)) = (stated, place(stated));
    if worst > 1.0 {
        // A few items name an origin that does not fit their own nodes.
        for o in (0..n).filter(|&o| o != stated) {
            let (r, a, w) = place(o);
            if w < worst {
                (origin_used, rot, at, worst) = (o, r, a, w);
            }
        }
        if origin_used != stated {
            out.origin_refit += 1;
        }
        if worst > 1.0 {
            out.origin_misfit += 1;
        }
    }
    // An item whose map nodes no rigid placement reaches (its nodes were
    // moved apart in the editor): bend the curves so each node end meets
    // its map node, blending the nodes' offsets by inverse square distance.
    let mut pulls: Vec<(P3, P3)> = Vec::new();
    if worst > 1.0 {
        for (ni, pn) in def.desc.nodes.iter().enumerate() {
            let slot = (ni + n - origin_used) % n;
            if let Some(&mi) = p.nodes.get(slot).and_then(|u| ctx.node_index.get(u)) {
                let placed = add(at, qrot(rot, pn.position.map(f64::from)));
                pulls.push((placed, sub(ctx.nodes[mi as usize].pos, placed)));
            }
        }
    }
    let warp = |q: P3| -> P3 {
        if pulls.is_empty() {
            return q;
        }
        let (mut sum, mut total) = ([0.0; 3], 0.0);
        for (placed, delta) in &pulls {
            let d = sub(q, *placed);
            let w = 1.0 / (dot(d, d) + 1e-4);
            sum = add(sum, mul(*delta, w));
            total += w;
        }
        add(q, mul(sum, 1.0 / total))
    };
    let world = |v: [f32; 3]| add(at, qrot(rot, v.map(f64::from)));
    // job-offers-answers.md 11.9: exits map back to world as placement + q * p, no mirroring.
    out.exits.extend(def.desc.exits.iter().map(|&v| crate::Exit { prefab: p.uid, pos: world(v) }));
    // The prefab's UI-map shape, placed like its exits (gps-map-draw.md P1).
    let road_looks_at = |nav: u32| -> [u16; 2] {
        // P2: the item node the point's control node bit names; a value that is not one bit names node 0.
        let bit = nav & 0xFF;
        let slot = if bit.is_power_of_two() && bit < 0x80 && (bit.trailing_zeros() as usize) < n { (bit.trailing_zeros() as usize + n - origin_used) % n } else { 0 };
        let mut looks = [crate::NO_MAP_LOOK; 2];
        if let Some(rn) = p.nodes.get(slot).and_then(|u| ctx.node_index.get(u)).map(|&i| &ctx.nodes[i as usize]) {
            for (k, other) in [rn.fwd, rn.back].into_iter().enumerate() {
                if other != p.uid {
                    looks[k] = ctx.road_look.get(&other).copied().unwrap_or(crate::NO_MAP_LOOK);
                }
            }
        }
        looks
    };
    let item_flags = p.hflags;
    crate::mapshape::build(&def.desc.map_points, item, item_flags, &|v| { let w = world(v); [w[0], w[2]] }, &road_looks_at, &mut out.map_lines, &mut out.map_polys, &mut out.map_poly_pts);
    if def.desc.curves.is_empty() {
        return;
    }
    let map_node = |desc_node: usize| -> u32 {
        let slot = (desc_node + n - origin_used) % n;
        p.nodes.get(slot).and_then(|u| ctx.node_index.get(u)).copied().unwrap_or(NONE)
    };
    let country = (node.flags >> 8) as u8;
    let first = out.edges.len() as u32;
    let mut pts: Vec<P3> = Vec::new();
    for (ci, c) in def.desc.curves.iter().enumerate() {
        let (p0, p1) = (world(c.start), world(c.end));
        let chord = sub(p1, p0);
        let len = norm(chord);
        let d0 = qrot(rot, qrot(q64(c.start_rotation), mul(FORWARD, def.facing)));
        let d1 = qrot(rot, qrot(q64(c.end_rotation), mul(FORWARD, def.facing)));
        pts.clear();
        if len < 0.01 {
            pts.extend([p0, p1]);
        } else {
            let k = segment_count(d0, d1, chord, 7.5, 24);
            for s in 0..=k {
                pts.push(hermite(p0, mul(d0, len), p1, mul(d1, len), s as f64 / k as f64).0);
            }
        }
        for q in pts.iter_mut() {
            *q = warp(*q);
        }
        let mut e = blank(kind::PREFAB, item);
        e.def = def.name;
        e.lane = ci as i16;
        e.curve_flags = c.flags;
        (e.semaphore, e.traffic_rule) = def.extras.get(ci).copied().unwrap_or((-1, u16::MAX));
        e.country = country;
        // route-advisor.md 12.2: a prefab curve counts max(straight distance between its end points, stored length).
        e.curve_len = (len as f32).max(c.length);
        push_edge(out, &pts, e);
        if c.length > 0.5 {
            let made = f64::from(out.edges.last().map_or(0.0, |e| e.length));
            out.length_error.0 += (made / f64::from(c.length) - 1.0).abs();
            out.length_error.1 += 1;
        }
        for &next in &c.next {
            if (next as usize) < def.desc.curves.len() {
                out.links.push((first + ci as u32, first + next, link::CONTINUE));
            }
        }
    }
    for (ni, pn) in def.desc.nodes.iter().enumerate() {
        let node = map_node(ni);
        for &c in &pn.input_lanes {
            if let Some(e) = out.edges.get_mut((first + c) as usize).filter(|_| (c as usize) < def.desc.curves.len()) {
                e.start_node = node;
            }
        }
        for &c in &pn.output_lanes {
            if let Some(e) = out.edges.get_mut((first + c) as usize).filter(|_| (c as usize) < def.desc.curves.len()) {
                e.end_node = node;
            }
        }
        // The part builder reads exactly six input and six output slots (traffic-complete 27.93 item 2); a curve's slot position + 1 is its nibble.
        for (k, &c) in pn.input_slots.iter().take(6).enumerate() {
            if let Some(e) = out.edges.get_mut((first + c) as usize).filter(|e| (c as usize) < def.desc.curves.len() && e.slot[0] == 0) {
                e.slot[0] = k as u8 + 1;
            }
        }
        for (k, &c) in pn.output_slots.iter().take(6).enumerate() {
            if let Some(e) = out.edges.get_mut((first + c) as usize).filter(|e| (c as usize) < def.desc.curves.len() && e.slot[1] == 0) {
                e.slot[1] = k as u8 + 1;
            }
        }
    }
}

struct Defs {
    names: Names,
    looks: HashMap<u64, Look>,
    look_infos: Vec<LookInfo>,
    prefabs: HashMap<u64, PrefabDef>,
    lane_ok: Vec<bool>,
}

fn load_defs(vfs: &Vfs, jobs: &Jobs, raw: &Raw) -> Defs {
    wts_trace::zone!("nav load defs");
    let mut names = Names::default();
    let mut looks = HashMap::new();
    let mut look_infos = Vec::new();
    let num = |u: &wts_formats::sii::Unit, key: &str| u.get(key).and_then(|v| v.trim().parse::<f32>().ok());
    for (token, u) in definitions(vfs, "def/world", "road_look") {
        let left: Vec<u16> = u.all("lanes_left").map(|l| names.id16(l)).collect();
        let right: Vec<u16> = u.all("lanes_right").map(|l| names.id16(l)).collect();
        let offset = num(&u, "road_offset").unwrap_or(0.0);
        let index = look_infos.len() as u16;
        look_infos.push(LookInfo {
            name: names.id(&token),
            lanes_left: left.len() as u16,
            lanes_right: right.len() as u16,
            offset,
            shoulder_left: num(&u, "shoulder_space_left").or_else(|| num(&u, "shoulder_size_left")).unwrap_or(-1.0),
            shoulder_right: num(&u, "shoulder_space_right").or_else(|| num(&u, "shoulder_size_right")).unwrap_or(-1.0),
        });
        let shifts = |key: &str| u.all(key).map(|v| v.trim().trim_start_matches('(').split(',').next().and_then(|x| x.trim().parse::<f64>().ok()).unwrap_or(0.0)).collect::<Vec<f64>>();
        let (shift_left, shift_right) = (shifts("lane_offsets_left"), shifts("lane_offsets_right"));
        looks.insert(wts_formats::token(&token), Look { index, left, right, offset: f64::from(offset), shift_left, shift_right });
    }
    let lane_ok = names.list.iter().map(|n| road_lane(n)).collect();

    let prefab_units = definitions(vfs, "def/world", "prefab");
    let mut used: Vec<u64> = raw.prefabs.iter().map(|p| p.model).collect();
    used.sort_unstable();
    used.dedup();
    let wanted: Vec<(u64, String, String)> = used
        .iter()
        .filter_map(|&t| {
            let token = wts_formats::token_text(t);
            let path = prefab_units.get(&token)?.get("prefab_desc")?.to_string();
            Some((t, token, path))
        })
        .collect();
    let parsed = jobs.map(&wanted, 4, &|(_, _, path)| {
        let bytes = vfs.read(path).ok()?;
        Some((ppd::parse(&bytes).ok()?, ppd::curve_extras(&bytes).ok()?))
    });
    let mut prefabs = HashMap::new();
    for ((token, text, _), p) in wanted.iter().zip(parsed) {
        let Some((desc, extras)) = p else { continue };
        // Which way a curve's rotation faces is not documented: take the sign
        // that agrees with the curves' own start-to-end direction.
        let vote: f64 = desc.curves.iter().map(|c| dot(qrot(q64(c.start_rotation), FORWARD), sub(c.end.map(f64::from), c.start.map(f64::from)))).sum();
        let extras = extras.iter().map(|x| (x.semaphore_id.clamp(-1, 127) as i8, if x.traffic_rule.is_empty() { u16::MAX } else { names.id16(&x.traffic_rule) })).collect();
        prefabs.insert(*token, PrefabDef { name: names.id16(text), desc, extras, facing: if vote < 0.0 { -1.0 } else { 1.0 } });
    }
    Defs { names, looks, look_infos, prefabs, lane_ok }
}

/// Ferry and train connections: (from port, to port).
fn load_connections(vfs: &Vfs) -> Vec<(String, String)> {
    let (files, _) = vfs.list("def/ferry/connection");
    let mut out = Vec::new();
    for f in files.iter().filter(|f| f.ends_with(".sii")) {
        for u in units(vfs, &format!("def/ferry/connection/{f}")) {
            if u.kind != "ferry_connection" {
                continue;
            }
            let mut parts = u.name.split('.');
            if let (Some(_), Some(a), Some(b)) = (parts.next(), parts.next(), parts.next()) {
                out.push((a.to_string(), b.to_string()));
            }
        }
    }
    out
}

struct Counts {
    sectors: usize,
    map_nodes: usize,
    roads: usize,
    prefabs: usize,
    ferry_items: usize,
    connections: usize,
    no_look: usize,
    no_desc: usize,
    no_node: usize,
    origin_refit: usize,
    origin_misfit: usize,
    strict_links: usize,
    loose_links: usize,
    /// Links made where a lane end and a lane start coincide on different map nodes.
    position_links: usize,
    residual_median: f64,
    residual_p99: f64,
    curve_length_error: f64,
    ports_by_reach: usize,
    ports_unlinked: usize,
    countries: usize,
    /// Lane ends at a map node with no continuation, by what is beyond.
    unlinked: Vec<String>,
    landmarks: String,
}

/// Builds the whole map's graph. Runs the per-sector and per-item work on `jobs`.
pub fn build(vfs: &Vfs, jobs: &Jobs) -> Result<Graph> {
    wts_trace::zone!("nav build");
    let map = map_name(vfs)?;
    let mut raw = load_raw(vfs, jobs, &map)?;
    let mut defs = load_defs(vfs, jobs, &raw);

    let mut node_index: HashMap<u64, u32> = HashMap::with_capacity(raw.nodes.len());
    let mut nodes: Vec<RawNode> = Vec::with_capacity(raw.nodes.len());
    for n in raw.nodes.drain(..) {
        if let std::collections::hash_map::Entry::Vacant(e) = node_index.entry(n.uid) {
            e.insert(nodes.len() as u32);
            nodes.push(n);
        }
    }
    // Items: roads, then prefabs, then ferries.
    let item_total = raw.roads.len() + raw.prefabs.len();
    let ranges: Vec<Range<usize>> = (0..item_total).step_by(1024).map(|s| s..(s + 1024).min(item_total)).collect();
    let road_look: HashMap<u64, u16> = raw.roads.iter().filter_map(|r| defs.looks.get(&r.look).map(|l| (r.uid, l.index))).collect();
    let ctx = Ctx { node_index: &node_index, road_look: &road_look, nodes: &nodes, looks: &defs.looks, prefabs: &defs.prefabs, lane_ok: &defs.lane_ok };
    let chunks = {
        wts_trace::zone!("nav lanes");
        jobs.map(&ranges, 1, &|range| {
            wts_trace::span!("nav lane chunk");
            let mut out = Chunk::default();
            for i in range.clone() {
                if i < raw.roads.len() {
                    gen_road(&ctx, &raw.roads[i], i as u32, &mut out);
                } else {
                    gen_prefab(&ctx, &raw.prefabs[i - raw.roads.len()], i as u32, &mut out);
                }
            }
            out
        })
    };
    let mut edges: Vec<PEdge> = Vec::new();
    let mut pts: Vec<P3> = Vec::new();
    let mut links: Vec<(u32, u32, u32)> = Vec::new();
    let mut counts = Counts {
        sectors: raw.sectors,
        map_nodes: nodes.len(),
        roads: raw.roads.len(),
        prefabs: raw.prefabs.len(),
        ferry_items: raw.ferries.len(),
        connections: 0,
        no_look: 0,
        no_desc: 0,
        no_node: 0,
        origin_refit: 0,
        origin_misfit: 0,
        strict_links: 0,
        loose_links: 0,
        position_links: 0,
        residual_median: 0.0,
        residual_p99: 0.0,
        curve_length_error: 0.0,
        ports_by_reach: 0,
        ports_unlinked: 0,
        countries: 0,
        unlinked: Vec::new(),
        landmarks: String::new(),
    };
    let mut length_error = (0.0, 0usize);
    let mut exits: Vec<crate::Exit> = Vec::new();
    // Chunks are in item order, so these stay sorted by item.
    let (mut map_lines, mut map_polys, mut map_poly_pts): (Vec<crate::MapLine>, Vec<crate::MapPoly>, Vec<[f64; 2]>) = (Vec::new(), Vec::new(), Vec::new());
    for c in chunks {
        let (e0, p0) = (edges.len() as u32, pts.len() as u32);
        edges.extend(c.edges.into_iter().map(|mut e| {
            e.pt0 += p0;
            // Spec world-content-2.md section 22.1: the planner refuses hidden and secret roads and prefabs.
            let road = (e.item as usize) < raw.roads.len();
            let hidden = if road {
                raw.roads[e.item as usize].hflags & (1 << 25 | 1 << 16) != 0
            } else {
                raw.prefabs.get(e.item as usize - raw.roads.len()).is_some_and(|p| p.hflags & (1 << 17 | 1 << 5) != 0)
            };
            if hidden {
                e.flags |= eflag::HIDDEN;
            }
            // gps-map-draw.md R1: what the UI map reads of the item's header flags.
            let hf = if road { raw.roads[e.item as usize].hflags } else { raw.prefabs.get(e.item as usize - raw.roads.len()).map_or(0, |p| p.hflags) };
            e.mflags = if road {
                (if hf >> 16 & 1 != 0 { crate::mflag::ROAD_SECRET } else { 0 }) | if hf >> 25 & 1 != 0 { crate::mflag::UI_HIDDEN } else { 0 }
            } else {
                (if hf >> 5 & 1 != 0 { crate::mflag::PREFAB_SECRET } else { 0 }) | if hf >> 17 & 1 != 0 { crate::mflag::UI_HIDDEN } else { 0 }
            };

            // Spec route-advisor.md 1.5: an item is slow-time (time compression 3) when its node 0 has flag bit 25.
            let node0 = if road { Some(raw.roads[e.item as usize].n0) } else { raw.prefabs.get(e.item as usize - raw.roads.len()).and_then(|p| p.nodes.first().copied()) };
            if node0.and_then(|u| node_index.get(&u)).is_some_and(|&i| slow_time(nodes[i as usize].flags)) {
                e.flags |= eflag::SLOW_TIME;
                // job-offers-answers.md 11.8 (1): in city = slow-time and (node bit 24 at either end,
                // or the item's city bit: road header bit 23, prefab header bit 20).
                let bit24 = |n: u32| nodes.get(n as usize).is_some_and(|n| n.flags >> 24 & 1 != 0);
                let city_bit = if road { raw.roads[e.item as usize].hflags >> 23 & 1 != 0 } else { raw.prefabs.get(e.item as usize - raw.roads.len()).is_some_and(|p| p.hflags >> 20 & 1 != 0) };
                if bit24(e.start_node) || bit24(e.end_node) || city_bit {
                    e.flags |= eflag::IN_CITY;
                }
            }
            // 11.8 (4): a roundabout prefab (header bit 3) costs x2 in every mode.
            if !road && raw.prefabs.get(e.item as usize - raw.roads.len()).is_some_and(|p| p.hflags >> 3 & 1 != 0) {
                e.flags |= eflag::ROUNDABOUT;
            }
            // Spec job-offers-answers.md 11.2: closed to trucks when the start node's restriction field
            // (flag bits 5-7 leaving along its forward item, 28-30 along its backward item) has bit 0.
            if let Some(n) = nodes.get(e.start_node as usize) {
                let uid = if road { raw.roads[e.item as usize].uid } else { raw.prefabs.get(e.item as usize - raw.roads.len()).map_or(0, |p| p.uid) };
                let bit = if n.fwd == uid { 5 } else if n.back == uid { 28 } else { 32 };
                if bit < 32 && n.flags >> bit & 1 != 0 {
                    e.flags |= eflag::TRUCK_CLOSED;
                }
            }
            e
        }));
        pts.extend(c.pts);
        links.extend(c.links.into_iter().map(|(a, b, k)| (a + e0, b + e0, k)));
        counts.no_look += c.no_look;
        counts.no_desc += c.no_desc;
        counts.no_node += c.no_node;
        counts.origin_refit += c.origin_refit;
        counts.origin_misfit += c.origin_misfit;
        length_error.0 += c.length_error.0;
        length_error.1 += c.length_error.1;
        exits.extend(c.exits);
        let first = map_poly_pts.len() as u32;
        map_lines.extend(c.map_lines);
        map_polys.extend(c.map_polys.into_iter().map(|mut q| {
            q.first += first;
            q
        }));
        map_poly_pts.extend(c.map_poly_pts);
    }
    exits.sort_by_key(|x| x.prefab);
    counts.curve_length_error = length_error.0 / length_error.1.max(1) as f64;

    link_at_nodes(&mut edges, &pts, &mut links, &mut counts);
    link_by_position(&mut edges, &pts, &mut links, &mut counts);
    {
        // The map's own topology: a road joins its two nodes, a prefab all of
        // its nodes. Items outside the largest such group cannot be reached
        // from the main network whatever the lanes do.
        wts_trace::zone!("nav node topology");
        let mut parent: Vec<u32> = (0..nodes.len() as u32).collect();
        let mut join = |a: u32, b: u32| {
            let (a, b) = (find(&mut parent, a), find(&mut parent, b));
            if a != b {
                parent[a.max(b) as usize] = a.min(b);
            }
        };
        let item_node = |i: usize| -> Option<u32> {
            if i < raw.roads.len() { node_index.get(&raw.roads[i].n0).copied() } else { raw.prefabs[i - raw.roads.len()].nodes.first().and_then(|u| node_index.get(u)).copied() }
        };
        for r in &raw.roads {
            if let (Some(&a), Some(&b)) = (node_index.get(&r.n0), node_index.get(&r.n1)) {
                join(a, b);
            }
        }
        for p in &raw.prefabs {
            let mut it = p.nodes.iter().filter_map(|u| node_index.get(u).copied());
            if let Some(first) = it.next() {
                for other in it {
                    join(first, other);
                }
            }
        }
        let mut weight: HashMap<u32, u32> = HashMap::new();
        let roots: Vec<Option<u32>> = (0..item_total).map(|i| item_node(i).map(|n| find(&mut parent, n))).collect();
        for r in roots.iter().flatten() {
            *weight.entry(*r).or_insert(0) += 1;
        }
        let main = weight.iter().max_by_key(|x| *x.1).map(|x| *x.0);
        for e in edges.iter_mut() {
            if roots[e.item as usize] != main {
                e.flags |= eflag::OFF_NETWORK;
            }
        }
    }
    {
        // Lane ends at a map node that found no continuation: what is beyond.
        let mut continues = vec![false; edges.len()];
        for &(from, _, k) in &links {
            continues[from as usize] |= k == link::CONTINUE;
        }
        let road_by_uid: HashMap<u64, usize> = raw.roads.iter().enumerate().map(|(i, r)| (r.uid, i)).collect();
        let prefab_by_uid: HashMap<u64, usize> = raw.prefabs.iter().enumerate().map(|(i, p)| (p.uid, i)).collect();
        let mut tally: HashMap<String, (usize, P3)> = HashMap::new();
        let (mut ends_total, mut ends_open) = (0usize, 0usize);
        for (i, e) in edges.iter().enumerate() {
            if continues[i] || e.end_node == NONE || e.flags & eflag::NOT_ROAD_LANE != 0 {
                continue;
            }
            let own = if (e.item as usize) < raw.roads.len() { raw.roads[e.item as usize].uid } else { raw.prefabs[e.item as usize - raw.roads.len()].uid };
            let node = &nodes[e.end_node as usize];
            let other = if node.back == own { node.fwd } else { node.back };
            let from = if e.kind == kind::ROAD { "road" } else { "prefab" };
            let beyond = if other == 0 {
                "nothing".to_string()
            } else if let Some(&r) = road_by_uid.get(&other) {
                match defs.looks.get(&raw.roads[r].look) {
                    None => "a road without a road look".to_string(),
                    Some(l) => format!("a road with {} lanes this way", if raw.roads[r].n0 == node.uid { l.right.len() } else { l.left.len() }),
                }
            } else if let Some(&p) = prefab_by_uid.get(&other) {
                match defs.prefabs.get(&raw.prefabs[p].model) {
                    None => "a prefab without a descriptor".to_string(),
                    Some(d) => format!("prefab {}", defs.names.list[usize::from(d.name)]),
                }
            } else {
                "an item that is neither road nor prefab".to_string()
            };
            let slot = tally.entry(format!("{from} lane -> {beyond}")).or_insert((0, end_of(e, &pts).0));
            slot.0 += 1;
            ends_total += 1;
            ends_open += usize::from(other == 0);
        }
        let mut v: Vec<_> = tally.into_iter().collect();
        v.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(&b.0)));
        counts.unlinked = v.into_iter().take(24).map(|(k, (n, p))| format!("{n:>7}  {k}  (e.g. x,z {:.0},{:.0})", p[0], p[2])).collect();
        counts.unlinked.insert(0, format!("{ends_open:>7}  of {ends_total} such ends ({:.1}%) have no map item beyond the node: the map's own dead ends", 100.0 * ends_open as f64 / ends_total.max(1) as f64));
    }
    add_ferries(vfs, &raw, &node_index, &nodes, &mut defs.names, &mut edges, &mut pts, &mut links, &mut counts);
    let miles = map == "usa";
    let limits = load_limits(vfs, miles);
    counts.countries = limits.countries;

    let mut items: Vec<ItemInfo> = Vec::with_capacity(item_total + raw.ferries.len());
    items.extend(raw.roads.iter().map(|r| ItemInfo { uid: r.uid, flags: r.rflags, aux: r.hflags, kdop: r.kdop }));
    for p in &raw.prefabs {
        let aux = if p.profile == 0 { NONE } else { defs.names.id(&wts_formats::token_text(p.profile)) };
        items.push(ItemInfo { uid: p.uid, flags: p.hflags, aux, kdop: p.kdop });
    }
    for f in &raw.ferries {
        items.push(ItemInfo { uid: f.uid, flags: f.hflags, aux: defs.names.id(&wts_formats::token_text(f.port)), kdop: f.kdop });
    }

    let (snap_index, snap_pos) = snap_nodes(&raw, &nodes, &edges);
    let node_links = edge_node_links(&raw, &nodes, &edges);
    // 27.93 item 2 applies at nodes with no connected road; a road-connected node keeps no slot nibble (RT-ROADWORD-FIELDS open).
    let road_uids: std::collections::HashSet<u64> = raw.roads.iter().map(|r| r.uid).collect();
    let road_node = |n: u32| nodes.get(n as usize).is_some_and(|x| road_uids.contains(&x.fwd) || road_uids.contains(&x.back));
    let cleared: Vec<[u8; 2]> = edges.iter().map(|e| [if road_node(e.start_node) { 0 } else { e.slot[0] }, if road_node(e.end_node) { 0 } else { e.slot[1] }]).collect();
    for (e, c) in edges.iter_mut().zip(cleared) {
        e.slot = c;
    }
    let mut graph = assemble(map, edges, pts, links, items, defs, &limits, &snap_index, &node_links);
    graph.snap_nodes = snap_pos.into();
    graph.exits = exits.into();
    graph.map_lines = map_lines.into();
    graph.map_polys = map_polys.into();
    graph.map_poly_pts = map_poly_pts.into();
    // 27.55: the item's own map nodes (file order), found by uid, sorted by prefab uid (stable).
    let mut prefab_nodes: Vec<crate::PrefabNode> = raw.prefabs.iter().flat_map(|p| p.nodes.iter().filter_map(|u| node_index.get(u)).map(|&i| { let n = &nodes[i as usize]; let f = qrot(q64(n.rot), FORWARD); let l = f[0].hypot(f[2]).max(1e-9); crate::PrefabNode { prefab: p.uid, pos: n.pos, dir: [(f[0] / l) as f32, (f[2] / l) as f32] } })).collect();
    prefab_nodes.sort_by_key(|n| n.prefab);
    graph.prefab_nodes = prefab_nodes.into();
    mark_main(&mut graph);
    let landmark_start = std::time::Instant::now();
    let landmarks = crate::alt::build(&mut graph);
    counts.landmarks = format!("{} landmark lanes, distance tables in {} ms", landmarks.len(), landmark_start.elapsed().as_millis());
    graph.report = report(&graph, &counts);
    Ok(graph)
}

fn end_of(e: &PEdge, pts: &[P3]) -> (P3, P3) {
    let last = (e.pt0 + u32::from(e.npt) - 1) as usize;
    (pts[last], unit(sub(pts[last], pts[last - 1])))
}
fn start_of(e: &PEdge, pts: &[P3]) -> (P3, P3) {
    let first = e.pt0 as usize;
    (pts[first], unit(sub(pts[first + 1], pts[first])))
}

/// Joins lane ends to lane starts of the other item at every map node.
fn link_at_nodes(edges: &mut [PEdge], pts: &[P3], links: &mut Vec<(u32, u32, u32)>, counts: &mut Counts) {
    wts_trace::zone!("nav link");
    let mut ends: Vec<(u32, u32)> = edges.iter().enumerate().filter(|(_, e)| e.end_node != NONE).map(|(i, e)| (e.end_node, i as u32)).collect();
    let mut starts: Vec<(u32, u32)> = edges.iter().enumerate().filter(|(_, e)| e.start_node != NONE).map(|(i, e)| (e.start_node, i as u32)).collect();
    ends.sort_unstable();
    starts.sort_unstable();
    let mut has_pred = vec![false; edges.len()];
    for &(_, to, k) in links.iter() {
        if k == link::CONTINUE {
            has_pred[to as usize] = true;
        }
    }
    let mut residuals: Vec<f32> = Vec::new();
    let group = |list: &[(u32, u32)], at: usize| -> usize {
        let mut end = at;
        while end < list.len() && list[end].0 == list[at].0 {
            end += 1;
        }
        end
    };
    let (mut ei, mut si) = (0, 0);
    while ei < ends.len() {
        let e_end = group(&ends, ei);
        let node = ends[ei].0;
        while si < starts.len() && starts[si].0 < node {
            si += 1;
        }
        let s_end = if si < starts.len() && starts[si].0 == node { group(&starts, si) } else { si };
        let (eg, sg) = (&ends[ei..e_end], &starts[si..s_end]);
        for &(_, e) in eg {
            let (pe, te) = end_of(&edges[e as usize], pts);
            let mut any = false;
            let mut best: Option<(f64, u32)> = None;
            for &(_, s) in sg {
                if edges[s as usize].item == edges[e as usize].item {
                    continue;
                }
                let (ps, ts) = start_of(&edges[s as usize], pts);
                if dot(te, ts) < 0.3 {
                    continue;
                }
                let d = norm(sub(ps, pe));
                if d <= STRICT_LINK_M {
                    links.push((e, s, link::CONTINUE));
                    has_pred[s as usize] = true;
                    residuals.push(d as f32);
                    any = true;
                } else if d <= LOOSE_LINK_M && best.is_none_or(|b| d < b.0) {
                    best = Some((d, s));
                }
            }
            if !any
                && let Some((_, s)) = best {
                    links.push((e, s, link::CONTINUE));
                    has_pred[s as usize] = true;
                    edges[e as usize].flags |= eflag::LOOSE_LINK;
                    counts.loose_links += 1;
                }
        }
        // A lane that starts here with nothing leading in takes the nearest end.
        for &(_, s) in sg {
            if has_pred[s as usize] {
                continue;
            }
            let (ps, ts) = start_of(&edges[s as usize], pts);
            let mut best: Option<(f64, u32)> = None;
            for &(_, e) in eg {
                if edges[s as usize].item == edges[e as usize].item {
                    continue;
                }
                let (pe, te) = end_of(&edges[e as usize], pts);
                let d = norm(sub(ps, pe));
                if dot(te, ts) >= 0.3 && d <= LOOSE_LINK_M && best.is_none_or(|b| d < b.0) {
                    best = Some((d, e));
                }
            }
            if let Some((_, e)) = best {
                links.push((e, s, link::CONTINUE));
                has_pred[s as usize] = true;
                edges[e as usize].flags |= eflag::LOOSE_LINK;
                counts.loose_links += 1;
            }
        }
        ei = e_end;
    }
    counts.strict_links = residuals.len();
    residuals.sort_unstable_by(f32::total_cmp);
    if !residuals.is_empty() {
        counts.residual_median = f64::from(residuals[residuals.len() / 2]);
        counts.residual_p99 = f64::from(residuals[residuals.len() * 99 / 100]);
    }
}

#[allow(clippy::too_many_arguments)]
fn add_ferries(vfs: &Vfs, raw: &Raw, node_index: &HashMap<u64, u32>, nodes: &[RawNode], names: &mut Names, edges: &mut Vec<PEdge>, pts: &mut Vec<P3>, links: &mut Vec<(u32, u32, u32)>, counts: &mut Counts) {
    wts_trace::zone!("nav ferries");
    let mut pairs: Vec<(String, String)> = load_connections(vfs).into_iter().flat_map(|(a, b)| [(a.clone(), b.clone()), (b, a)]).collect();
    pairs.sort();
    pairs.dedup();
    let ports: HashMap<String, usize> = raw.ferries.iter().enumerate().map(|(i, f)| (wts_formats::token_text(f.port), i)).collect();
    let lane_edges = edges.len();
    let (mut has_succ, mut has_pred) = (vec![false; lane_edges], vec![false; lane_edges]);
    for &(a, b, k) in links.iter() {
        if k == link::CONTINUE {
            has_succ[a as usize] = true;
            has_pred[b as usize] = true;
        }
    }
    let prefab_item: HashMap<u64, u32> = raw.prefabs.iter().enumerate().map(|(i, p)| (p.uid, (raw.roads.len() + i) as u32)).collect();
    let port_pos = |f: &RawFerry| node_index.get(&f.node).map(|&n| nodes[n as usize].pos);
    // Lanes that reach a port (`arriving`) or leave it.
    let port_lanes = |f: &RawFerry, arriving: bool, by_reach: &mut usize| -> Vec<u32> {
        let mut found: Vec<u32> = Vec::new();
        if let Some(&item) = prefab_item.get(&f.prefab) {
            found = (0..lane_edges as u32).filter(|&e| edges[e as usize].item == item && !(if arriving { has_succ[e as usize] } else { has_pred[e as usize] })).collect();
        }
        if found.is_empty()
            && let Some(at) = port_pos(f) {
                let near = (0..lane_edges as u32)
                    .filter(|&e| edges[e as usize].flags & eflag::NOT_ROAD_LANE == 0)
                    .map(|e| {
                        let p = if arriving { end_of(&edges[e as usize], pts).0 } else { start_of(&edges[e as usize], pts).0 };
                        (norm(sub(p, at)), e)
                    })
                    .filter(|(d, _)| *d <= PORT_REACH_M)
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                if let Some((_, e)) = near {
                    found.push(e);
                    *by_reach += 1;
                }
            }
        found
    };
    let mut cache: HashMap<(usize, bool), Vec<u32>> = HashMap::new();
    let (mut new_edges, mut new_pts): (Vec<PEdge>, Vec<P3>) = (Vec::new(), Vec::new());
    for (a, b) in &pairs {
        let (Some(&ia), Some(&ib)) = (ports.get(a), ports.get(b)) else { continue };
        let (fa, fb) = (&raw.ferries[ia], &raw.ferries[ib]);
        let (Some(pa), Some(pb)) = (port_pos(fa), port_pos(fb)) else { continue };
        let mut by_reach = 0;
        let from = cache.entry((ia, true)).or_insert_with(|| port_lanes(fa, true, &mut by_reach)).clone();
        let to = cache.entry((ib, false)).or_insert_with(|| port_lanes(fb, false, &mut by_reach)).clone();
        counts.ports_by_reach += by_reach;
        if from.is_empty() || to.is_empty() {
            counts.ports_unlinked += 1;
        }
        let id = (lane_edges + new_edges.len()) as u32;
        let mut e = blank(if fa.hflags & FERRY_IS_TRAIN != 0 { kind::TRAIN } else { kind::FERRY }, (raw.roads.len() + raw.prefabs.len() + ia) as u32);
        e.def = names.id16(b);
        e.pt0 = (pts.len() + new_pts.len()) as u32;
        e.npt = 2;
        e.length = norm(sub(pb, pa)).max(1.0) as f32;
        new_pts.extend([pa, pb]);
        new_edges.push(e);
        links.extend(from.iter().map(|&x| (x, id, link::CONTINUE)));
        links.extend(to.iter().map(|&x| (id, x, link::CONTINUE)));
        counts.connections += 1;
    }
    drop(cache);
    edges.extend(new_edges);
    pts.extend(new_pts);
}

fn sector_of(p: P3) -> (i32, i32) {
    ((p[0] / SECTOR_SIZE).floor() as i32, (p[2] / SECTOR_SIZE).floor() as i32)
}

fn cell_key(gx: i32, gz: i32) -> u64 {
    u64::from(gx as u32) << 32 | u64::from(gz as u32)
}

/// Slot a key hashes to in a table of `1 << bits` slots.
pub(crate) fn cell_slot(key: u64, bits: u32) -> usize {
    (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - bits)) as usize
}

/// The map nodes an offer route may start or end at (job-offers-answers.md 11.7 (3)): every item joined
/// there is a road or prefab without the hidden or secret bit (road 25, 16; prefab 17, 5), the node's
/// restriction fields (flag bit 5 forward, 28 backward) do not close it to trucks, and a lane that is
/// not hidden starts or ends there. Returns raw node index -> snap index (`NONE` for others) and the
/// snap nodes' positions.
fn snap_nodes(raw: &Raw, nodes: &[RawNode], edges: &[PEdge]) -> (Vec<u32>, Vec<[f64; 3]>) {
    let road: HashMap<u64, u32> = raw.roads.iter().map(|r| (r.uid, r.hflags & (1 << 25 | 1 << 16))).collect();
    let prefab: HashMap<u64, u32> = raw.prefabs.iter().map(|p| (p.uid, p.hflags & (1 << 17 | 1 << 5))).collect();
    let visible = |uid: u64| uid == 0 || road.get(&uid).or_else(|| prefab.get(&uid)).is_some_and(|&bits| bits == 0);
    let mut in_network = vec![false; nodes.len()];
    for e in edges.iter().filter(|e| e.flags & eflag::HIDDEN == 0) {
        for n in [e.start_node, e.end_node] {
            if let Some(x) = in_network.get_mut(n as usize) {
                *x = true;
            }
        }
    }
    let mut index = vec![NONE; nodes.len()];
    let mut pos = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        let open = !(n.fwd != 0 && n.flags >> 5 & 1 != 0) && !(n.back != 0 && n.flags >> 28 & 1 != 0);
        if in_network[i] && open && visible(n.fwd) && visible(n.back) {
            index[i] = pos.len() as u32;
            pos.push(n.pos);
        }
    }
    (index, pos)
}

/// Per edge, the [`nlink`] bits: a bit is set when the lane's start (end) node has no item
/// beyond the lane's own item. A node keeps the item on each side (`back`, `fwd`); one of them is
/// the lane's own item, so the other being 0 means nothing is joined there. Ferry and train
/// links have no map node here and get no bits.
fn edge_node_links(raw: &Raw, nodes: &[RawNode], edges: &[PEdge]) -> Vec<u8> {
    let own_uid = |item: u32| -> Option<u64> {
        let i = item as usize;
        raw.roads.get(i).map(|r| r.uid).or_else(|| raw.prefabs.get(i.wrapping_sub(raw.roads.len())).map(|p| p.uid))
    };
    let unlinked = |node: u32, own: u64| nodes.get(node as usize).is_some_and(|n| if n.back == own { n.fwd } else { n.back } == 0);
    edges
        .iter()
        .map(|e| {
            let Some(own) = own_uid(e.item).filter(|_| e.kind < kind::FERRY) else { return 0 };
            let start = if unlinked(e.start_node, own) { nlink::START_UNLINKED } else { 0 };
            let end = if unlinked(e.end_node, own) { nlink::END_UNLINKED } else { 0 };
            start | end
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn assemble(map: String, edges: Vec<PEdge>, pts: Vec<P3>, mut links: Vec<(u32, u32, u32)>, items: Vec<ItemInfo>, defs: Defs, limits: &Limits, snap_index: &[u32], node_links: &[u8]) -> Graph {
    wts_trace::zone!("nav assemble");
    // Edges ordered by sector, then by build order.
    let keys: Vec<(i32, i32)> = edges.iter().map(|e| sector_of(pts[e.pt0 as usize])).collect();
    let mut order: Vec<u32> = (0..edges.len() as u32).collect();
    order.sort_by_key(|&i| (keys[i as usize], i));
    let mut new_id = vec![0u32; edges.len()];
    for (new, &old) in order.iter().enumerate() {
        new_id[old as usize] = new as u32;
    }
    for l in &mut links {
        *l = (new_id[l.0 as usize], new_id[l.1 as usize], l.2);
    }
    links.sort_unstable_by_key(|l| (l.0, l.2, l.1));
    links.dedup();

    let mut g = Graph { map, items: items.into(), looks: defs.look_infos.into(), names: defs.names.list, ..Graph::default() };
    g.edges.to_mut().reserve(edges.len());
    g.points.to_mut().reserve(pts.len());
    let mut li = 0;
    for &old in &order {
        let e = &edges[old as usize];
        let key = keys[old as usize];
        if g.sectors.last().is_none_or(|s| (s.x, s.z) != key) {
            g.sectors.to_mut().push(SectorInfo { x: key.0, z: key.1, edge_start: g.edges.len() as u32, edge_count: 0, point_start: g.points.len() as u32, point_count: 0 });
        }
        let sector = g.sectors.len() as u32 - 1;
        let origin = [f64::from(key.0) * SECTOR_SIZE, f64::from(key.1) * SECTOR_SIZE];
        let first_point = g.points.len() as u32;
        for p in &pts[e.pt0 as usize..e.pt0 as usize + usize::from(e.npt)] {
            g.points.to_mut().push([(p[0] - origin[0]) as f32, p[1] as f32, (p[2] - origin[1]) as f32]);
        }
        let id = g.edges.len() as u32;
        let succ_start = g.succ.len() as u32;
        let mut dead = true;
        while li < links.len() && links[li].0 == id {
            if g.succ.len() as u32 - succ_start < 255 {
                g.succ.to_mut().push(links[li].1 | links[li].2 << link::SHIFT);
                dead &= links[li].2 != link::CONTINUE;
            }
            li += 1;
        }
        let (mut speed, mut truck) = (0, 0);
        if e.kind == kind::ROAD && e.lane_type != u16::MAX && e.country != 0 {
            let class = speed_class(&g.names[usize::from(e.lane_type)]);
            if let Some(&(c, t)) = limits.by_country.get(&(e.country, class.to_string())) {
                (speed, truck) = (c, t);
            }
        }
        g.curve_len.to_mut().push(if e.curve_len > 0.0 { e.curve_len } else { e.length });
        let snap = |n: u32| snap_index.get(n as usize).copied().unwrap_or(NONE);
        g.edge_snap.to_mut().push([snap(e.start_node), snap(e.end_node)]);
        g.edge_slot.to_mut().push(e.slot);
        g.edges.to_mut().push(Edge {
            first_point,
            succ_start,
            length: e.length,
            item: e.item,
            curve_flags: e.curve_flags,
            sector,
            point_count: e.npt,
            flags: e.flags | if dead { eflag::DEAD_END } else { 0 },
            def: e.def,
            lane_type: e.lane_type,
            traffic_rule: e.traffic_rule,
            lane: e.lane,
            succ_count: (g.succ.len() as u32 - succ_start) as u8,
            kind: e.kind,
            speed_kph: speed,
            semaphore: e.semaphore,
            truck_kph: truck,
            country: e.country,
            reserved: [node_links[old as usize], e.mflags],
        });
        let s = g.sectors.to_mut().last_mut().expect("sector pushed");
        s.edge_count += 1;
        s.point_count += u32::from(e.npt);
    }
    let mut has_pred = vec![false; g.edges.len()];
    for &v in &g.succ {
        if link::kind(v) == link::CONTINUE {
            has_pred[link::edge(v) as usize] = true;
        }
    }
    for (e, p) in g.edges.iter_mut().zip(&has_pred) {
        if !p {
            e.flags |= eflag::NO_PREDECESSOR;
        }
    }
    build_grid(&mut g);
    g
}

/// Calls `f(cell key, edge, segment, distance along the edge)` for each cell a
/// segment's box touches.
fn for_cells(g: &Graph, mut f: impl FnMut(u64, u32, usize, f32)) {
    for (id, e) in g.edges.iter().enumerate() {
        if e.kind >= kind::FERRY {
            continue;
        }
        let o = g.origin(e.sector);
        let p = g.local_points(id as u32);
        let mut s = 0.0f32;
        for (i, w) in p.windows(2).enumerate() {
            let cell = |v: f32, o: f64| ((o + f64::from(v)) / CELL_SIZE).floor() as i32;
            let (x0, x1) = (cell(w[0][0].min(w[1][0]), o[0]), cell(w[0][0].max(w[1][0]), o[0]));
            let (z0, z1) = (cell(w[0][2].min(w[1][2]), o[1]), cell(w[0][2].max(w[1][2]), o[1]));
            for gx in x0..=x1 {
                for gz in z0..=z1 {
                    f(cell_key(gx, gz), id as u32, i, s);
                }
            }
            s += norm(sub(w[1].map(f64::from), w[0].map(f64::from))) as f32;
        }
    }
}

fn build_grid(g: &mut Graph) {
    wts_trace::zone!("nav grid");
    let mut count: HashMap<u64, u32> = HashMap::new();
    for_cells(g, |key, _, _, _| *count.entry(key).or_insert(0) += 1);
    let bits = (count.len().max(1) * 2).next_power_of_two().trailing_zeros().max(4);
    let mut cells = vec![Cell { key: 0, start: 0, count: 0 }; 1 << bits];
    let mut total = 0u32;
    let mut keys: Vec<(u64, u32)> = count.into_iter().collect();
    keys.sort_unstable();
    for (key, n) in keys {
        let mut slot = cell_slot(key, bits);
        while cells[slot].count != 0 {
            slot = (slot + 1) & ((1 << bits) - 1);
        }
        // `count` is filled back up as segments are placed.
        cells[slot] = Cell { key, start: total, count: n };
        total += n;
    }
    let mut segs = vec![Seg { a: [0.0; 3], b: [0.0; 3], edge: 0, s0: 0.0 }; total as usize];
    let mut filled: HashMap<u64, u32> = HashMap::new();
    let mut placed: Vec<(usize, Seg)> = Vec::with_capacity(total as usize);
    for_cells(g, |key, edge, i, s0| {
        let mut slot = cell_slot(key, bits);
        while cells[slot].key != key || cells[slot].count == 0 {
            slot = (slot + 1) & ((1 << bits) - 1);
        }
        let n = filled.entry(key).or_insert(0);
        // Coordinates relative to the corner of the sector the cell is in.
        let (gx, gz) = ((key >> 32) as u32 as i32, key as u32 as i32);
        let corner = [f64::from(gx.div_euclid(CELLS)) * SECTOR_SIZE, f64::from(gz.div_euclid(CELLS)) * SECTOR_SIZE];
        let (a, b) = (g.point(edge, i), g.point(edge, i + 1));
        let local = |p: P3| [(p[0] - corner[0]) as f32, p[1] as f32, (p[2] - corner[1]) as f32];
        placed.push(((cells[slot].start + *n) as usize, Seg { a: local(a), b: local(b), edge, s0 }));
        *n += 1;
    });
    for (at, seg) in placed {
        segs[at] = seg;
    }
    g.cells = cells.into();
    g.segs = segs.into();
}

fn find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x {
        parent[x as usize] = parent[parent[x as usize] as usize];
        x = parent[x as usize];
    }
    x
}

/// Connected components over every successor entry. Returns the component of
/// each edge and the components' sizes.
pub fn components(g: &Graph) -> (Vec<u32>, Vec<u32>) {
    let n = g.edges.len();
    let mut parent: Vec<u32> = (0..n as u32).collect();
    for e in 0..n as u32 {
        for &v in g.successors(e) {
            let (a, b) = (find(&mut parent, e), find(&mut parent, link::edge(v)));
            if a != b {
                parent[a.max(b) as usize] = a.min(b);
            }
        }
    }
    let mut label = vec![NONE; n];
    let mut sizes: Vec<u32> = Vec::new();
    let mut comp = vec![0u32; n];
    for e in 0..n as u32 {
        let r = find(&mut parent, e) as usize;
        if label[r] == NONE {
            label[r] = sizes.len() as u32;
            sizes.push(0);
        }
        comp[e as usize] = label[r];
        sizes[label[r] as usize] += 1;
    }
    (comp, sizes)
}

fn report(g: &Graph, c: &Counts) -> String {
    wts_trace::zone!("nav report");
    let mut s = String::new();
    let n = g.edges.len();
    let count = |f: &dyn Fn(&Edge) -> bool| g.edges.iter().filter(|e| f(e)).count();
    let (comp, sizes) = components(g);
    let largest = sizes.iter().enumerate().max_by_key(|x| *x.1).map_or(0, |x| x.0 as u32);
    let in_largest = sizes.get(largest as usize).copied().unwrap_or(0) as usize;
    let _ = writeln!(s, "map                       {}", g.map);
    let _ = writeln!(s, "sector files read         {}", c.sectors);
    let _ = writeln!(s, "sectors with lanes        {}", g.sectors.len());
    let _ = writeln!(s, "map nodes                 {}", c.map_nodes);
    let _ = writeln!(s, "road items                {}", c.roads);
    let _ = writeln!(s, "prefab items              {}", c.prefabs);
    let _ = writeln!(s, "lane edges, all           {n}");
    let _ = writeln!(s, "  road lanes              {}", count(&|e| e.kind == kind::ROAD));
    let _ = writeln!(s, "    not for road vehicles {}", count(&|e| e.flags & eflag::NOT_ROAD_LANE != 0));
    let _ = writeln!(s, "    left-hand traffic     {}", count(&|e| e.flags & eflag::LEFT_HAND != 0));
    let _ = writeln!(s, "    with a speed limit    {}  ({} countries have limits)", count(&|e| e.speed_kph != 0), c.countries);
    let _ = writeln!(s, "  prefab curves           {}", count(&|e| e.kind == kind::PREFAB));
    let _ = writeln!(s, "    with a signal slot    {}", count(&|e| e.kind == kind::PREFAB && e.semaphore >= 0));
    let _ = writeln!(s, "    with a priority value {}", count(&|e| e.priority() != 0));
    let _ = writeln!(s, "    with a traffic rule   {}", count(&|e| e.kind == kind::PREFAB && e.traffic_rule != u16::MAX));
    let _ = writeln!(s, "    with a blinker hint   {}", count(&|e| e.blinker() != 0));
    let _ = writeln!(s, "  ferry links             {}  ({} ferry items, {} links made)", count(&|e| e.kind == kind::FERRY), c.ferry_items, c.connections);
    let _ = writeln!(s, "  train links             {}", count(&|e| e.kind == kind::TRAIN));
    let _ = writeln!(s, "successor entries         {}", g.succ.len());
    let _ = writeln!(s, "  lane changes            {}", g.succ.iter().filter(|&&v| link::kind(v) != link::CONTINUE).count());
    let _ = writeln!(s, "  end-to-start links      {}  (gap median {:.3} m, 99th percentile {:.3} m)", c.strict_links, c.residual_median, c.residual_p99);
    let _ = writeln!(s, "  links by wide tolerance {}", c.loose_links);
    let _ = writeln!(s, "  links by position only  {}  (end and start within 1 m, same heading, not on one map node)", c.position_links);
    let _ = writeln!(s, "dead-end lanes            {}  (road {}, prefab {})", count(&|e| e.flags & eflag::DEAD_END != 0), count(&|e| e.flags & eflag::DEAD_END != 0 && e.kind == kind::ROAD), count(&|e| e.flags & eflag::DEAD_END != 0 && e.kind == kind::PREFAB));
    let _ = writeln!(s, "lanes nothing leads into  {}", count(&|e| e.flags & eflag::NO_PREDECESSOR != 0));
    let _ = writeln!(s, "items skipped             {} roads without a road look, {} prefabs without a descriptor, {} with a node missing", c.no_look, c.no_desc, c.no_node);
    let _ = writeln!(s, "prefab origin node        {} items placed by another origin node than they state (the stated one leaves a node over 1 m off), {} that no origin fits", c.origin_refit, c.origin_misfit);
    let _ = writeln!(s, "ferry ports               {} linked by nearest lane, {} links with a port no lane reaches", c.ports_by_reach, c.ports_unlinked);
    let _ = writeln!(s, "prefab curve length       mean |built / stored - 1| = {:.4}", c.curve_length_error);
    let _ = writeln!(s, "components                {}", sizes.len());
    let _ = writeln!(s, "largest component         {in_largest} edges = {:.3}% of all", 100.0 * in_largest as f64 / n.max(1) as f64);

    // The rest, by cause.
    #[derive(Default, Clone)]
    struct Info {
        edges: u32,
        road: u32,
        prefab: u32,
        not_road: u32,
        off: u32,
        sample: u32,
    }
    let mut info = vec![Info::default(); sizes.len()];
    for (i, e) in g.edges.iter().enumerate() {
        let x = &mut info[comp[i] as usize];
        if x.edges == 0 {
            x.sample = i as u32;
        }
        x.edges += 1;
        x.road += u32::from(e.kind == kind::ROAD);
        x.prefab += u32::from(e.kind == kind::PREFAB);
        x.not_road += u32::from(e.flags & eflag::NOT_ROAD_LANE != 0);
        x.off += u32::from(e.flags & eflag::OFF_NETWORK != 0);
    }
    const CAUSES: [&str; 5] = [
        "lane type not for road vehicles (rails and such)",
        "items the map's own node topology keeps apart from the main network (scenery roads, closed areas)",
        "prefab curves no road lane reaches (yards, parking, closed prefabs)",
        "road lanes linked to no prefab or other road",
        "small road and prefab network apart from the main one",
    ];
    let mut by_cause: [(usize, usize, Vec<(u32, u32)>); 5] = Default::default();
    for (ci, x) in info.iter().enumerate() {
        if ci as u32 == largest {
            continue;
        }
        let cause = if x.not_road > 0 { 0 } else if x.off == x.edges { 1 } else if x.road == 0 { 2 } else if x.prefab == 0 { 3 } else { 4 };
        by_cause[cause].0 += 1;
        by_cause[cause].1 += x.edges as usize;
        by_cause[cause].2.push((x.edges, x.sample));
    }
    let road_vehicle = n - by_cause[0].1;
    let _ = writeln!(s, "largest, road vehicles    {:.3}% of the {road_vehicle} edges outside rail-type components", 100.0 * in_largest as f64 / road_vehicle.max(1) as f64);
    let on_network = road_vehicle - by_cause[1].1;
    let _ = writeln!(s, "largest, main network     {:.3}% of the {on_network} road-vehicle edges whose items the map joins to the main network", 100.0 * in_largest as f64 / on_network.max(1) as f64);
    let clean = |e: &Edge| e.kind < kind::FERRY && e.flags & (eflag::NOT_ROAD_LANE | eflag::OFF_NETWORK) == 0;
    let (main, of) = (count(&|e| clean(e) && e.flags & eflag::MAIN != 0), count(&clean));
    let _ = writeln!(s, "drivable both ways        {main} of the {of} road-vehicle lanes on main-network items can all reach each other driving forward = {:.3}%", 100.0 * main as f64 / of.max(1) as f64);
    for (name, kinds) in [("road lanes", kind::ROAD), ("prefab curves", kind::PREFAB)] {
        let of = |f: &dyn Fn(u16) -> bool| count(&|e| e.kind == kinds && e.flags & (eflag::NOT_ROAD_LANE | eflag::OFF_NETWORK) == 0 && f(e.flags));
        let _ = writeln!(s, "  {name:<14} {} drivable both ways, {} only reached from it (lead to an end), {} only lead into it (start from nothing), {} neither", of(&|f| f & eflag::MAIN != 0), of(&|f| f & (eflag::MAIN | eflag::FROM_MAIN | eflag::TO_MAIN) == eflag::FROM_MAIN), of(&|f| f & (eflag::MAIN | eflag::FROM_MAIN | eflag::TO_MAIN) == eflag::TO_MAIN), of(&|f| f & (eflag::FROM_MAIN | eflag::TO_MAIN) == 0));
    }
    let _ = writeln!(s, "outside the largest       {} edges in {} components:", n - in_largest, sizes.len().saturating_sub(1));
    for (i, (comps, edges, list)) in by_cause.iter_mut().enumerate() {
        let _ = writeln!(s, "  {:>7} edges {:>6.3}%  {:>6} components  {}", edges, 100.0 * *edges as f64 / n.max(1) as f64, comps, CAUSES[i]);
        list.sort_unstable_by(|a, b| b.cmp(a));
        for &(size, sample) in list.iter().take(3) {
            let p = g.point(sample, 0);
            let _ = writeln!(s, "            largest: {size} edges near x {:.0} z {:.0}", p[0], p[2]);
        }
    }
    // Dead ends of road-vehicle lanes: is a lane start of another item close by?
    let mut starts: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
    let lane = |e: &Edge| e.kind < kind::FERRY && e.flags & eflag::NOT_ROAD_LANE == 0;
    for (i, _) in g.edges.iter().enumerate().filter(|(_, e)| lane(e)) {
        let p = g.point(i as u32, 0);
        starts.entry(((p[0] / 16.0).floor() as i32, (p[2] / 16.0).floor() as i32)).or_default().push(i as u32);
    }
    let mut near: HashMap<String, (usize, Vec<u32>)> = HashMap::new();
    for (i, e) in g.edges.iter().enumerate().filter(|(_, e)| lane(e) && e.flags & eflag::DEAD_END != 0) {
        let last = usize::from(e.point_count) - 1;
        let (p, q) = (g.point(i as u32, last), g.point(i as u32, last - 1));
        let dir = unit(sub(p, q));
        let (cx, cz) = ((p[0] / 16.0).floor() as i32, (p[2] / 16.0).floor() as i32);
        let mut best: Option<(f64, u32)> = None;
        for (dx, dz) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
            for &o in starts.get(&(cx + dx, cz + dz)).map_or(&[][..], |v| v) {
                let other = &g.edges[o as usize];
                if other.item == e.item {
                    continue;
                }
                let a = g.point(o, 0);
                let d = norm(sub(a, p));
                if d <= 15.0 && dot(unit(sub(g.point(o, 1), a)), dir) >= 0.3 && best.is_none_or(|b| d < b.0) {
                    best = Some((d, o));
                }
            }
        }
        let name = |k: u8| if k == kind::ROAD { "road" } else { "prefab" };
        let key = match best {
            None => format!("{} lane ends with no lane start of another item within 15 m", name(e.kind)),
            Some((d, o)) => format!("{} lane ends {} from a {} lane start it is not linked to", name(e.kind), if d <= 2.25 { "under 2.25 m" } else if d <= 7.0 { "2.25 to 7 m" } else { "7 to 15 m" }, name(g.edges[o as usize].kind)),
        };
        let slot = near.entry(key).or_default();
        slot.0 += 1;
        if slot.1.len() < 3 {
            slot.1.push(i as u32);
        }
    }
    let mut near: Vec<_> = near.into_iter().collect();
    near.sort_by(|a, b| b.1.0.cmp(&a.1.0));
    let _ = writeln!(s, "lane ends at a map node with no continuation, by what is beyond the node (top 24):");
    for line in &c.unlinked {
        let _ = writeln!(s, "  {line}");
    }
    let _ = writeln!(s, "dead ends of road-vehicle lanes, by what is near the end:");
    for (key, (count, samples)) in near {
        let at: Vec<String> = samples.iter().map(|&e| { let p = g.point(e, usize::from(g.edges[e as usize].point_count) - 1); format!("{:.0},{:.0}", p[0], p[2]) }).collect();
        let _ = writeln!(s, "  {count:>7}  {key}  (e.g. x,z {})", at.join("  "));
    }
    let _ = writeln!(s, "memory                    {:.1} MiB  (edges {:.1}, points {:.1}, grid {:.1}, landmarks {:.1})", g.bytes() as f64 / 1048576.0, (g.edges.len() * 44 + g.succ.len() * 4) as f64 / 1048576.0, (g.points.len() * 12) as f64 / 1048576.0, (g.cells.len() * 16 + g.segs.len() * 32) as f64 / 1048576.0, (g.alt.len() * 4) as f64 / 1048576.0);
    let _ = writeln!(s, "route landmarks           {}", c.landmarks);
    s
}

/// Prints what the lane model rests on, measured on the install: road look
/// attribute names, lane type names, where prefab curves start and end beside
/// each kind of road, and which item flag bits go with left-hand traffic.
pub fn probe(vfs: &Vfs, jobs: &Jobs) -> Result<String> {
    let map = map_name(vfs)?;
    let raw = load_raw(vfs, jobs, &map)?;
    let defs = load_defs(vfs, jobs, &raw);
    let mut s = String::new();
    let mut keys: HashMap<String, usize> = HashMap::new();
    let mut lane_names: HashMap<String, usize> = HashMap::new();
    for u in definitions(vfs, "def/world", "road_look").values() {
        for (k, v) in &u.attributes {
            *keys.entry(k.clone()).or_insert(0) += 1;
            if k.starts_with("lanes_") {
                *lane_names.entry(v.clone()).or_insert(0) += 1;
            }
        }
    }
    let mut sorted = |m: HashMap<String, usize>, title: &str| {
        let mut v: Vec<_> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let _ = writeln!(s, "{title}:");
        for (k, n) in v {
            let _ = writeln!(s, "  {n:>7}  {k}");
        }
    };
    sorted(keys, "road look attributes");
    sorted(lane_names, "lane type names in road looks");

    let mut node_index: HashMap<u64, u32> = HashMap::new();
    for (i, n) in raw.nodes.iter().enumerate() {
        node_index.entry(n.uid).or_insert(i as u32);
    }
    let roads: HashMap<u64, &RawRoad> = raw.roads.iter().map(|r| (r.uid, r)).collect();
    // (lanes left, lanes right, offset in cm) -> rounded sideways positions seen.
    let mut seen: HashMap<(usize, usize, i64), HashMap<String, usize>> = HashMap::new();
    let mut bits = [[[0usize; 2]; 2]; 64];
    let mut facing = [0usize; 2];
    let mut place = [0.0f64; 7];
    let mut fit = [[0usize; 2]; 2];
    for d in defs.prefabs.values() {
        facing[usize::from(d.facing < 0.0)] += 1;
    }
    for p in &raw.prefabs {
        let Some(def) = defs.prefabs.get(&p.model) else { continue };
        let n = def.desc.nodes.len();
        let (Some(origin), Some(&node0)) = (def.desc.nodes.get(usize::from(p.origin)), p.nodes.first().and_then(|u| node_index.get(u))) else { continue };
        let node = &raw.nodes[node0 as usize];
        let dir = origin.direction.map(f64::from);
        let yaw = (-dir[0]).atan2(-dir[2]);
        let rot = qmul(q64(node.rot), [(-yaw * 0.5).cos(), 0.0, (-yaw * 0.5).sin(), 0.0]);
        let at = sub(node.pos, qrot(rot, origin.position.map(f64::from)));
        let world = |v: [f32; 3]| add(at, qrot(rot, v.map(f64::from)));
        {
            // Placement check: where the descriptor's other nodes land against their map nodes.
            let d = qrot(q64(node.rot), FORWARD);
            let heading = (-d[0]).atan2(-d[2]) - yaw;
            let flat = [(heading * 0.5).cos(), 0.0, (heading * 0.5).sin(), 0.0];
            let at_flat = sub(node.pos, qrot(flat, origin.position.map(f64::from)));
            for (ni, pn) in def.desc.nodes.iter().enumerate() {
                let slot = (ni + n - usize::from(p.origin) % n) % n;
                if slot == 0 { continue; }
                let Some(&mi) = p.nodes.get(slot).and_then(|u| node_index.get(u)) else { continue };
                let m = raw.nodes[mi as usize].pos;
                let full = sub(world(pn.position), m);
                let level = sub(add(at_flat, qrot(flat, pn.position.map(f64::from))), m);
                place[0] += (full[0] * full[0] + full[2] * full[2]).sqrt();
                place[1] += full[1].abs();
                place[2] += (level[0] * level[0] + level[2] * level[2]).sqrt();
                place[3] += level[1].abs();
                place[4] += 1.0;
                if full[1].abs() > 1.0 { place[5] += 1.0; }
                if level[1].abs() > 1.0 { place[6] += 1.0; }
            }
        }
        for (ni, pn) in def.desc.nodes.iter().enumerate() {
            let slot = (ni + n - usize::from(p.origin) % n) % n;
            let Some(&mi) = p.nodes.get(slot).and_then(|u| node_index.get(u)) else { continue };
            let mn = &raw.nodes[mi as usize];
            let other = if mn.back == p.uid { mn.fwd } else { mn.back };
            let Some(road) = roads.get(&other) else { continue };
            let Some(look) = defs.looks.get(&road.look) else { continue };
            let right = right_of(qrot(q64(mn.rot), FORWARD));
            let lat = |c: u32, start: bool| def.desc.curves.get(c as usize).map(|c| dot(sub(world(if start { c.start } else { c.end }), mn.pos), right));
            // Curves that start here take lanes arriving at this node.
            let arriving: Vec<f64> = pn.input_lanes.iter().filter_map(|&c| lat(c, true)).collect();
            let leaving: Vec<f64> = pn.output_lanes.iter().filter_map(|&c| lat(c, false)).collect();
            let at_second = road.n1 == mn.uid;
            let (mut fwd, mut back) = if at_second { (arriving, leaving) } else { (leaving, arriving) };
            fwd.sort_by(f64::total_cmp);
            back.sort_by(f64::total_cmp);
            let text = format!("first-to-second {:?}  second-to-first {:?}", fwd.iter().map(|v| (v * 4.0).round() / 4.0).collect::<Vec<_>>(), back.iter().map(|v| (v * 4.0).round() / 4.0).collect::<Vec<_>>());
            *seen.entry((look.left.len(), look.right.len(), (look.offset * 100.0).round() as i64)).or_default().entry(text).or_insert(0) += 1;
            let left_hand_road = road.hflags & ROAD_LEFT_HAND != 0;
            for (k, shifts) in [false, true].into_iter().enumerate() {
                let (mut f, mut b) = look.lanes(left_hand_road, shifts);
                f.sort_by(f64::total_cmp);
                b.sort_by(f64::total_cmp);
                let same = |x: &[f64], y: &[f64]| x.len() == y.len() && x.iter().zip(y).all(|(p, q)| (p - q).abs() < 0.3);
                fit[k][usize::from(same(&f, &fwd) && same(&b, &back))] += 1;
            }
            if !fwd.is_empty() && !back.is_empty() {
                let left_hand = usize::from(fwd.iter().sum::<f64>() / fwd.len() as f64 <= back.iter().sum::<f64>() / back.len() as f64);
                for b in 0..32 {
                    bits[b][usize::from(road.hflags >> b & 1 != 0)][left_hand] += 1;
                    bits[32 + b][usize::from(road.rflags >> b & 1 != 0)][left_hand] += 1;
                }
            }
        }
    }
    let _ = writeln!(s, "prefab placement, {} other nodes against their map nodes: full node rotation mean {:.3} m sideways, {:.3} m in height ({} over 1 m); heading only mean {:.3} m sideways, {:.3} m in height ({} over 1 m)", place[4], place[0] / place[4].max(1.0), place[1] / place[4].max(1.0), place[5], place[2] / place[4].max(1.0), place[3] / place[4].max(1.0), place[6]);
    for (k, name) in ["without lane_offsets", "with lane_offsets"].into_iter().enumerate() {
        let _ = writeln!(s, "lane model {name}: {} of {} road ends match the prefab curve ends within 0.3 m ({:.2}%)", fit[k][1], fit[k][0] + fit[k][1], 100.0 * fit[k][1] as f64 / (fit[k][0] + fit[k][1]).max(1) as f64);
    }
    let _ = writeln!(s, "prefab descriptors whose curve rotations face -Z: {}, +Z: {}", facing[0], facing[1]);
    let mut combos: Vec<_> = seen.into_iter().map(|(k, m)| (m.values().sum::<usize>(), k, m)).collect();
    combos.sort_by(|a, b| b.0.cmp(&a.0));
    let _ = writeln!(s, "sideways positions of prefab curve ends at road ends (m, right of the first-to-second direction), most common layouts:");
    for (total, (l, r, off), m) in combos.into_iter().take(14) {
        let _ = writeln!(s, " lanes_left {l} lanes_right {r} road_offset {:.2}: {total} road ends", off as f64 / 100.0);
        let mut v: Vec<_> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        for (text, n) in v.into_iter().take(3) {
            let _ = writeln!(s, "   {n:>6}  {text}");
        }
    }
    let _ = writeln!(s, "flag bits against the side lanes are seen on (two-way road ends): bit, set+right-hand, set+left-hand, clear+right-hand, clear+left-hand");
    for (b, t) in bits.iter().enumerate() {
        if t[1][0] + t[1][1] > 0 {
            let _ = writeln!(s, "  {} bit {:>2}: {:>7} {:>7} {:>7} {:>7}", if b < 32 { "header" } else { "road  " }, b % 32, t[1][0], t[1][1], t[0][0], t[0][1]);
        }
    }
    let mut ferry_flags: HashMap<u32, usize> = HashMap::new();
    for f in &raw.ferries {
        *ferry_flags.entry(f.hflags).or_insert(0) += 1;
    }
    let _ = writeln!(s, "ferry item header flags: {ferry_flags:?}");
    let _ = writeln!(s, "connections: {:?}", load_connections(vfs).iter().take(8).collect::<Vec<_>>());
    Ok(s)
}

/// The road-node graph `wts-bench` plans routes on (one vertex per map node,
/// an edge per road item, an edge between every two nodes of a prefab; a road
/// weighs the longer of its stored length and its chord), rebuilt here to give
/// the shortest node path between two positions as a yardstick for lane routes.
pub fn node_route(vfs: &Vfs, jobs: &Jobs, from: [f64; 2], to: [f64; 2]) -> Result<(f64, usize)> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let map = map_name(vfs)?;
    let (files, _) = vfs.list(&format!("map/{map}"));
    let stems: Vec<String> = files.iter().filter_map(|f| f.strip_suffix(".base")).map(str::to_string).collect();
    type Part = (Vec<(u64, P3)>, Vec<(u64, u64, f32)>, Vec<Vec<u64>>);
    fn walk(items: &[Item], nodes: &[Node], out: &mut Part) {
        out.0.extend(nodes.iter().map(|n| (n.uid, node_position(n))));
        for item in items {
            match &item.data {
                ItemData::Road(r) => out.1.push((r.node0_uid, r.node1_uid, r.length)),
                ItemData::Prefab(p) if p.head.node_uids.len() > 1 => out.2.push(p.head.node_uids.clone()),
                ItemData::Compound(c) => walk(&c.items, &c.nodes, out),
                _ => {}
            }
        }
    }
    let parts = jobs.map(&stems, 1, &|stem| -> Part {
        let mut out = Part::default();
        for ext in ["base", "aux"] {
            if let Some(sec) = vfs.read(&format!("map/{map}/{stem}.{ext}")).ok().and_then(|b| Sector::parse(&b).ok()) {
                walk(&sec.items, &sec.nodes, &mut out);
            }
        }
        out
    });
    let mut index: HashMap<u64, u32> = HashMap::new();
    let mut pos: Vec<P3> = Vec::new();
    for p in &parts {
        for (uid, at) in &p.0 {
            index.entry(*uid).or_insert_with(|| {
                pos.push(*at);
                pos.len() as u32 - 1
            });
        }
    }
    let mut adj: Vec<Vec<(u32, f32)>> = vec![Vec::new(); pos.len()];
    let mut on_road = vec![false; pos.len()];
    for p in &parts {
        for (n0, n1, length) in &p.1 {
            let (Some(&a), Some(&b)) = (index.get(n0), index.get(n1)) else { continue };
            let w = length.max(norm(sub(pos[a as usize], pos[b as usize])) as f32);
            adj[a as usize].push((b, w));
            adj[b as usize].push((a, w));
            on_road[a as usize] = true;
            on_road[b as usize] = true;
        }
        for uids in &p.2 {
            let ids: Vec<u32> = uids.iter().filter_map(|u| index.get(u).copied()).collect();
            for (i, &a) in ids.iter().enumerate() {
                for &b in &ids[i + 1..] {
                    let w = norm(sub(pos[a as usize], pos[b as usize])) as f32;
                    adj[a as usize].push((b, w));
                    adj[b as usize].push((a, w));
                }
            }
        }
    }
    let nearest = |q: [f64; 2]| (0..pos.len()).filter(|&i| on_road[i]).min_by(|&a, &b| ((pos[a][0] - q[0]).powi(2) + (pos[a][2] - q[1]).powi(2)).total_cmp(&((pos[b][0] - q[0]).powi(2) + (pos[b][2] - q[1]).powi(2))));
    let (Some(src), Some(dst)) = (nearest(from), nearest(to)) else { bail!("the map has no road nodes") };
    let mut best = vec![f64::INFINITY; pos.len()];
    let mut hops = vec![0u32; pos.len()];
    let mut heap = BinaryHeap::new();
    best[src] = 0.0;
    heap.push(Reverse((0u64, src as u32)));
    while let Some(Reverse((bits, u))) = heap.pop() {
        let d = f64::from_bits(bits);
        if d > best[u as usize] {
            continue;
        }
        if u as usize == dst {
            break;
        }
        for &(v, w) in &adj[u as usize] {
            let nd = d + f64::from(w);
            if nd < best[v as usize] {
                best[v as usize] = nd;
                hops[v as usize] = hops[u as usize] + 1;
                heap.push(Reverse((nd.to_bits(), v)));
            }
        }
    }
    if best[dst].is_infinite() {
        bail!("the road-node graph has no path between the two positions");
    }
    Ok((best[dst], hops[dst] as usize))
}

/// Positions of the map's city areas whose name contains `filter`, sorted by
/// name. A city can have several areas.
pub fn cities(vfs: &Vfs, jobs: &Jobs, filter: &str) -> Result<Vec<(String, [f64; 3])>> {
    let map = map_name(vfs)?;
    let raw = load_raw(vfs, jobs, &map)?;
    let at: HashMap<u64, P3> = raw.nodes.iter().map(|n| (n.uid, n.pos)).collect();
    let mut out: Vec<(String, [f64; 3])> = raw.cities.iter().filter_map(|(t, n)| Some((wts_formats::token_text(*t), *at.get(n)?))).filter(|(name, _)| name.contains(filter)).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// One map overlay item (a road shield, a toll or border icon, a landmark): the `look` token as text, the item's flag word
/// and its node's place.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayItem {
    pub look: String,
    pub flags: u32,
    pub pos: [f64; 3],
}

/// The map's overlay items in the order the sector files store them (sector files in the loader's order, base then aux
/// within one). That is the data order, not a draw rule (gps-map-draw.md G-SH1 is open). Items whose node is missing are left out.
pub fn map_overlays(vfs: &Vfs, jobs: &Jobs) -> Result<Vec<OverlayItem>> {
    let map = map_name(vfs)?;
    let raw = load_raw(vfs, jobs, &map)?;
    let at: HashMap<u64, P3> = raw.nodes.iter().map(|n| (n.uid, n.pos)).collect();
    Ok(raw.overlays.iter().filter_map(|(look, node, flags)| Some(OverlayItem { look: wts_formats::token_text(*look), flags: *flags, pos: *at.get(node)? })).collect())
}

/// Marks [`eflag::MAIN`] on the largest strongly connected group of edges
/// (Tarjan's algorithm, iterative) and returns its size.
fn mark_main(g: &mut Graph) -> usize {
    wts_trace::zone!("nav main network");
    let n = g.edges.len();
    let mut index = vec![NONE; n];
    let mut low = vec![0u32; n];
    let mut on_stack = vec![false; n];
    let mut group = vec![NONE; n];
    let mut stack: Vec<u32> = Vec::new();
    // (edge, next successor slot).
    let mut work: Vec<(u32, u32)> = Vec::new();
    let mut sizes: Vec<u32> = Vec::new();
    let mut counter = 0u32;
    for root in 0..n as u32 {
        if index[root as usize] != NONE {
            continue;
        }
        work.push((root, 0));
        while let Some(&(v, slot)) = work.last() {
            let vi = v as usize;
            if slot == 0 {
                index[vi] = counter;
                low[vi] = counter;
                counter += 1;
                stack.push(v);
                on_stack[vi] = true;
            }
            let e = &g.edges[vi];
            if slot < u32::from(e.succ_count) {
                work.last_mut().expect("just read").1 += 1;
                let w = link::edge(g.succ[(e.succ_start + slot) as usize]);
                let wi = w as usize;
                if index[wi] == NONE {
                    work.push((w, 0));
                } else if on_stack[wi] {
                    low[vi] = low[vi].min(index[wi]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent as usize] = low[parent as usize].min(low[vi]);
            }
            if low[vi] == index[vi] {
                let id = sizes.len() as u32;
                let mut size = 0;
                while let Some(w) = stack.pop() {
                    on_stack[w as usize] = false;
                    group[w as usize] = id;
                    size += 1;
                    if w == v {
                        break;
                    }
                }
                sizes.push(size);
            }
        }
    }
    let Some((best, &size)) = sizes.iter().enumerate().max_by_key(|x| *x.1) else { return 0 };
    // Forward and backward reach of the group.
    let mut reverse_start = vec![0u32; n + 1];
    for &v in &g.succ {
        reverse_start[link::edge(v) as usize + 1] += 1;
    }
    for i in 0..n {
        reverse_start[i + 1] += reverse_start[i];
    }
    let mut fill = reverse_start.clone();
    let mut reverse = vec![0u32; g.succ.len()];
    for (i, e) in g.edges.iter().enumerate() {
        for &v in &g.succ[e.succ_start as usize..e.succ_start as usize + usize::from(e.succ_count)] {
            let t = link::edge(v) as usize;
            reverse[fill[t] as usize] = i as u32;
            fill[t] += 1;
        }
    }
    for (flag, forward) in [(eflag::FROM_MAIN, true), (eflag::TO_MAIN, false)] {
        let mut queue: Vec<u32> = (0..n as u32).filter(|&e| group[e as usize] == best as u32).collect();
        let mut seen = vec![false; n];
        for &e in &queue {
            seen[e as usize] = true;
        }
        while let Some(e) = queue.pop() {
            let ei = e as usize;
            g.edges[ei].flags |= flag;
            let edge = g.edges[ei];
            let next: &[u32] = if forward { &g.succ[edge.succ_start as usize..edge.succ_start as usize + usize::from(edge.succ_count)] } else { &reverse[reverse_start[ei] as usize..reverse_start[ei + 1] as usize] };
            for &v in next {
                let t = if forward { link::edge(v) } else { v };
                if !seen[t as usize] {
                    seen[t as usize] = true;
                    queue.push(t);
                }
            }
        }
    }
    for (e, &id) in g.edges.iter_mut().zip(&group) {
        if id == best as u32 {
            e.flags |= eflag::MAIN;
        }
    }
    size as usize
}

/// Joins a lane end that found no continuation at its map node to lane
/// starts of other items that begin at the same place with the same heading.
/// Some prefabs put a second node on top of the road's node, and some curves
/// are in no node's lane list; their ends still meet within centimeters.
fn link_by_position(edges: &mut [PEdge], pts: &[P3], links: &mut Vec<(u32, u32, u32)>, counts: &mut Counts) {
    wts_trace::zone!("nav link by position");
    const CELL: f64 = 4.0;
    const REACH: f64 = 1.0;
    let mut continues = vec![false; edges.len()];
    for &(from, _, k) in links.iter() {
        continues[from as usize] |= k == link::CONTINUE;
    }
    let cell = |p: P3| ((p[0] / CELL).floor() as i32, (p[2] / CELL).floor() as i32);
    let mut starts: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
    for (i, e) in edges.iter().enumerate() {
        starts.entry(cell(start_of(e, pts).0)).or_default().push(i as u32);
    }
    for i in 0..edges.len() {
        if continues[i] {
            continue;
        }
        let (p, dir) = end_of(&edges[i], pts);
        let (cx, cz) = cell(p);
        let mut any = false;
        for dx in -1..=1 {
            for dz in -1..=1 {
                for &s in starts.get(&(cx + dx, cz + dz)).map_or(&[][..], |v| v) {
                    let other = &edges[s as usize];
                    if other.item == edges[i].item || (other.flags ^ edges[i].flags) & eflag::NOT_ROAD_LANE != 0 {
                        continue;
                    }
                    let (q, heading) = start_of(other, pts);
                    if norm(sub(q, p)) <= REACH && dot(dir, heading) >= 0.7 {
                        links.push((i as u32, s, link::CONTINUE));
                        any = true;
                    }
                }
            }
        }
        if any {
            edges[i].flags |= eflag::LOOSE_LINK;
            counts.position_links += 1;
        }
    }
}

/// One lane of a road, as the graph lays it out.
pub struct RoadLane {
    /// Name of the lane type (`traffic_lane.rail.train.cargo`, `traffic_lane.road...`).
    pub lane_type: String,
    /// Lane number counted from the road's center line, 0 innermost.
    pub index: usize,
    /// Runs from the road's second node to its first.
    pub reverse: bool,
    /// Centerline in the lane's own travel direction, world meters.
    pub points: Vec<[f64; 3]>,
}

/// The lanes of one road item between two nodes, from its look definition (`def/world/road_look*.sii`
/// unit). Same layout and sampling as the graph's road lanes; `ots probe` and the world content
/// (rail lanes for trains) use it without building the whole graph.
pub fn road_lanes(look: &wts_formats::sii::Unit, left_hand: bool, a: ([f64; 3], [f32; 4]), b: ([f64; 3], [f32; 4])) -> Vec<RoadLane> {
    let left: Vec<&str> = look.all("lanes_left").collect();
    let right: Vec<&str> = look.all("lanes_right").collect();
    let num = |key: &str| look.get(key).and_then(|v| v.trim().parse::<f64>().ok());
    let shifts = |key: &str| look.all(key).map(|v| v.trim().trim_start_matches('(').split(',').next().and_then(|x| x.trim().parse::<f64>().ok()).unwrap_or(0.0)).collect::<Vec<f64>>();
    let two_way = !left.is_empty() && !right.is_empty();
    let offset = num("road_offset").unwrap_or(0.0);
    let (shift_left, shift_right) = (shifts("lane_offsets_left"), shifts("lane_offsets_right"));
    let mirror = if left_hand { -1.0 } else { 1.0 };
    let chord = sub(b.0, a.0);
    let len = norm(chord);
    if len < 0.05 {
        return Vec::new();
    }
    let (d0, d1) = (qrot(q64(a.1), FORWARD), qrot(q64(b.1), FORWARD));
    let (m0, m1) = (mul(d0, len), mul(d1, len));
    let n = segment_count(d0, d1, chord, 6.0, 16);
    let mut out = Vec::new();
    for (side, lanes, sh) in [(1.0, &right, &shift_right), (-1.0, &left, &shift_left)] {
        for (i, lane_type) in lanes.iter().enumerate() {
            let lat = mirror * lane_offset(side, i, lanes.len(), two_way, offset, if APPLY_LANE_SHIFTS { sh.get(i).copied().unwrap_or(0.0) } else { 0.0 });
            let mut points: Vec<P3> = (0..=n)
                .map(|k| {
                    let (c, tan) = hermite(a.0, m0, b.0, m1, k as f64 / n as f64);
                    add(c, mul(right_of(tan), lat))
                })
                .collect();
            let reverse = side < 0.0;
            if reverse {
                points.reverse();
            }
            out.push(RoadLane { lane_type: (*lane_type).to_string(), index: i, reverse, points });
        }
    }
    out
}

#[cfg(test)]
mod node_link_tests {
    use super::*;

    fn node(uid: u64, back: u64, fwd: u64) -> RawNode {
        RawNode { uid, pos: [0.0; 3], rot: [0.0; 4], back, fwd, flags: 0 }
    }
    fn road(uid: u64) -> RawRoad {
        RawRoad { uid, kdop: [0.0; 10], hflags: 0, rflags: 0, look: 0, n0: 0, n1: 0, rvar: 0, lvar: 0, rtv: 0, ltv: 0, length: 0.0 }
    }

    /// Two roads joined at node 1; node 0 and node 2 have nothing beyond. Road 100 runs node 0 -> 1,
    /// road 200 runs node 1 -> 2. Lane edges: A on road 100, B on road 200, C road 200 reversed.
    #[test]
    fn start_node_without_a_beyond_item_sets_the_flag_and_a_joined_node_clears_it() {
        let raw = Raw { roads: vec![road(100), road(200)], ..Raw::default() };
        let nodes = vec![node(10, 0, 100), node(11, 100, 200), node(12, 200, 0)];
        let mk = |item, s, e| PEdge { start_node: s, end_node: e, ..blank(kind::ROAD, item) };
        let edges = vec![mk(0, 0, 1), mk(1, 1, 2), mk(1, 2, 1)];
        let bits = edge_node_links(&raw, &nodes, &edges);
        assert_eq!(bits[0], nlink::START_UNLINKED, "A: starts at a free node, ends at a joined one");
        assert_eq!(bits[1], nlink::END_UNLINKED, "B: starts at a joined node, ends at a free one");
        assert_eq!(bits[2], nlink::START_UNLINKED, "C: reversed, starts at the free node");
    }

    #[test]
    fn prefab_and_ferry_edges() {
        let raw = Raw { roads: vec![road(100)], prefabs: vec![RawPrefab { uid: 300, kdop: [0.0; 10], hflags: 0, model: 0, nodes: vec![], origin: 0, profile: 0 }], ..Raw::default() };
        // Prefab 300 sits at node 0 (road 100 beyond it) and node 1 (nothing beyond).
        let nodes = vec![node(10, 300, 100), node(11, 0, 300)];
        let mk = |kind, item, s, e| PEdge { start_node: s, end_node: e, ..blank(kind, item) };
        let edges = vec![mk(kind::PREFAB, 1, 0, 1), mk(kind::PREFAB, 1, 1, 0), mk(kind::FERRY, 2, NONE, NONE)];
        let bits = edge_node_links(&raw, &nodes, &edges);
        assert_eq!(bits, vec![nlink::END_UNLINKED, nlink::START_UNLINKED, 0]);
    }
}

#[cfg(test)]
mod slow_time_tests {
    use super::*;

    #[test]
    fn city_item_is_slow_time_and_road_is_not() {
        // A city prefab's node 0 with bit 25 (and its companion bit 24): time compression 3.
        let city = slow_time(0x0300_0000);
        assert!(city);
        assert_eq!(crate::time_compression(eflag::SLOW_TIME), 3.0);
        // An open road's node 0 without it: 19.
        assert!(!slow_time(0x0100_0000));
        assert_eq!(crate::time_compression(0), 19.0);
    }
}
