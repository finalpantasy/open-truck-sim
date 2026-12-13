//! The road map: the GPS mini-map of the route advisor and the full-screen
//! world map.
//!
//! Roads come from the lane graph (`wts-nav`), turned once at start-up into
//! the overlay's line set: one band per road item on its node line, as wide as the
//! map's width rule makes it, one stroke per pair of neighbouring prefab map points, and the
//! prefab map polygons (gps-map-draw.md); the cab's GPS screen draws the same set. Straight runs are thinned
//! (a point is dropped when it sits within [`THIN`] metres of the line through
//! its neighbors). Segments are grouped by map sector, so the mini-map draws
//! only the sectors around the truck. After that a frame costs a few
//! instanced draw calls and no CPU work per road.
//!
//! Colors, zoom heights and size factors are read from `/def/map_data.sii`
//! (its comments say what each value is for). City names come from
//! `/def/city.sii` and the city items of the map sectors; reading those takes
//! a few seconds, so it runs on its own thread and is cached beside the lane
//! graph.
//!
//! The mini-map is the map widget's camera at four zoom levels ([`mini_camera`], hud-complete.md 4.8); the world map is flat.
//! Roads the truck drives turn to the game's driven color (`driven.rs`).
//!
//! Differences from the game's map, for now: roads and prefabs the game hides from its map are
//! drawn; no background picture, crossroad arrows, road numbers or icons.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use wts_formats::vfs::Vfs;
use wts_nav::{Graph, SECTOR_SIZE, eflag, kind, mapshape, mflag};
use wts_render::overlay::{LineView, MapSeg, Overlay};

use super::{Font, Img, hex_color};

/// Width of one traffic lane on the map, metres.
const LANE: f32 = 4.5;
/// A point this close to the line through its neighbors is dropped, metres.
const THIN: f32 = 0.35;

#[derive(Clone, Copy)]
pub struct SectorRange {
    pub x: i32,
    pub z: i32,
    pub first: u32,
    pub count: u32,
    /// The last `dashed` segments of the range are the dash blocks of secret roads (gps-map-draw.md R1).
    pub dashed: u32,
    /// The prefab polygons of the cell: `MapData::quads[poly_first..][..poly_count]`.
    pub poly_first: u32,
    pub poly_count: u32,
}

/// Values of `/def/map_data.sii`.
#[derive(Clone, Copy)]
pub struct MapStyle {
    pub road: [u8; 4],
    pub outline: [u8; 4],
    /// `navigation_current_color`: the route (hud-complete.md 4.7). `road_discovered_color`: a road the player has driven.
    pub navigation: [u8; 4],
    pub discovered: [u8; 4],
    /// Camera heights: [2], [3] the mini-map's close and far zoom, [4]..[7] the world map's.
    pub uplift: [f32; 8],
    pub road_factor: [f32; 8],
    /// `map_3d_camera_pitch`: how far the 3D map's eye looks down from level, degrees.
    pub pitch: f32,
    /// `full_detail[0..7]`: the road fill of that map mode is dashed (hud-complete.md 4.8).
    pub full_detail: [bool; 8],
    /// Prefab polygon fills by kind (visual flag bit 17 light, 18 dark, 19 green; gps-map-draw.md P4):
    /// `prefab_color`, `prefab_obstacle_color`, `prefab_grass_color` and their `_discovered_` pairs.
    pub area: [Option<[u8; 4]>; 3],
    pub area_discovered: [Option<[u8; 4]>; 3],
}

impl MapStyle {
    pub fn load(vfs: &Vfs) -> MapStyle {
        let mut s = MapStyle { road: [112, 112, 112, 255], outline: [0, 0, 0, 255], navigation: super::route::COLOR, discovered: [255, 188, 32, 255], uplift: [50.0, 220.0, 900.0, 4000.0, 1000.0, 5000.0, 18500.0, 45000.0], road_factor: [1.0, 1.0, 1.5, 3.0, 1.0, 1.5, 4.5, 8.0], pitch: 40.0, full_detail: [true, true, true, true, true, true, false, false], area: [None; 3], area_discovered: [None; 3] };
        for u in wts_formats::defs::units(vfs, "/def/map_data.sii") {
            let color = |k: &str| u.get(k).and_then(hex_color);
            // No profile, so no road has been driven: every road is in the color of a new game.
            s.road = color("road_color").unwrap_or(s.road);
            s.outline = color("outline_color").unwrap_or(s.outline);
            // hud-complete.md 4.7: the active route is drawn in `navigation_current_color` (code default FF0C42DF when
            // the file does not set it, as stock's does not), not in `navigation_color`.
            s.navigation = color("navigation_current_color").unwrap_or(s.navigation);
            s.discovered = color("road_discovered_color").unwrap_or(s.discovered);
            for (k, name) in ["prefab", "prefab_obstacle", "prefab_grass"].into_iter().enumerate() {
                s.area[k] = color(&format!("{name}_color")).or(s.area[k]);
                s.area_discovered[k] = color(&format!("{name}_discovered_color")).or(s.area_discovered[k]);
            }
            s.pitch = u.get("map_3d_camera_pitch").and_then(|v| v.trim().parse().ok()).filter(|p: &f32| (5.0..=85.0).contains(p)).unwrap_or(s.pitch);
            for (i, v) in u.all("zoom_uplift").enumerate().take(8) {
                s.uplift[i] = v.trim().parse().unwrap_or(s.uplift[i]);
            }
            for (i, v) in u.all("road_size_factor").enumerate().take(8) {
                s.road_factor[i] = v.trim().parse().unwrap_or(s.road_factor[i]);
            }
            for (i, v) in u.all("full_detail").enumerate().take(8) {
                s.full_detail[i] = match v.trim() {
                    "true" => true,
                    "false" => false,
                    _ => s.full_detail[i],
                };
            }
        }
        s
    }
}

pub struct City {
    pub name: String,
    pub x: f32,
    pub z: f32,
}

pub struct MapData {
    pub sectors: Vec<SectorRange>,
    pub total: u32,
    pub style: MapStyle,
    /// The prefab polygons ([`build_segments`]).
    pub quads: Vec<MapQuad>,
    /// Filled by the loader thread; empty until it is done.
    pub cities: Arc<Mutex<Vec<City>>>,
    /// Road shields (map overlay items), loaded on a thread ([`super::shields`]).
    pub shields: super::shields::Shields,
}

/// `pts` moved `shift` metres to the right of its direction, into `out`.
fn offset(pts: &[[f32; 2]], shift: f32, out: &mut Vec<[f32; 2]>) {
    out.clear();
    for i in 0..pts.len() {
        let (a, b) = (pts[i.saturating_sub(1)], pts[(i + 1).min(pts.len() - 1)]);
        let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
        let len = (dx * dx + dz * dz).sqrt().max(1e-6);
        // Right of the direction of travel on a map with z down.
        out.push([pts[i][0] - dz / len * shift, pts[i][1] + dx / len * shift]);
    }
}

/// The half width the map's width rule gives a road item before the zoom's scale, world units
/// (hud-complete.md 4.8, "CLOSED 2026-12-09"): `n x 4.5 + s` over the item's `n` lanes (both lane
/// lists), with `s` the look's `ui_map_median_width` and, only while that is negative or unset,
/// its `road_offset` (0 when the file sets neither). `us_tmpla33`: 4 x 4.5 + 4.5 = 22.5.
/// The result is at least 9, and under two lanes it is then times 0.75 (the n < 2 answer in 4.8,
/// 2026-12-09): `us_tmpl52`, one lane, gives 6.75.
pub fn road_half_width(lanes: u32, median: Option<f32>, offset: Option<f32>) -> f32 {
    width_rule(lanes, road_s(median, offset))
}

/// The `s` of the width rule: `ui_map_median_width` when it is not negative, else `road_offset`, else 0.
fn road_s(median: Option<f32>, offset: Option<f32>) -> f32 {
    median.filter(|m| *m >= 0.0).or(offset).unwrap_or(0.0)
}

/// The width rule on a lane count and an `s` (4.8): max(n x 4.5 + s, 9), times 0.75 when n < 2.
fn width_rule(lanes: u32, s: f32) -> f32 {
    let w = (lanes as f32 * LANE + s).max(9.0);
    if lanes < 2 { w * 0.75 } else { w }
}

/// The half width of a road item at one end (4.8 "End merge"): when another road item joins that
/// end, the rule runs once on the larger lane count and, separately, the larger `s` of the two.
pub fn end_half_width(own: &RoadLook, far: Option<&RoadLook>) -> f32 {
    match far {
        Some(f) => width_rule(own.lanes.max(f.lanes), own.s.max(f.s)),
        None => own.half,
    }
}

/// The half widths of a road item at its start and end ([`end_half_width`]); the band runs linearly
/// between them along the item (4.8 "End merge": linear in the curve parameter; an end with no road
/// item beyond it keeps the item's own rule width).
pub fn item_half_width(own: &RoadLook, start: Option<&RoadLook>, end: Option<&RoadLook>) -> [f32; 2] {
    [end_half_width(own, start), end_half_width(own, end)]
}

/// The dash blocks of a road item's fill, as fractions of its length (4.8 "Road fill and outline
/// are dashed blocks"): n = ceil(length x 0.025) intervals; sample i = 0..n covers (4i - 1) / 4n to
/// (4i + 1) / 4n, clamped to the item. So a quarter interval at each end, half an interval for
/// every inner block and every gap, fixed to the item's ends. `dashed` false is one solid block.
pub fn dash_blocks(length: f32, dashed: bool) -> impl Iterator<Item = (f32, f32)> {
    let n = if dashed { ((length * 0.025).ceil() as u32).max(1) } else { 1 };
    let q = 1.0 / (4.0 * n as f32);
    (0..=n).filter_map(move |i| {
        if !dashed {
            return (i == 0).then_some((0.0, 1.0));
        }
        let t = 4.0 * i as f32;
        Some((((t - 1.0) * q).max(0.0), ((t + 1.0) * q).min(1.0)))
    })
}

/// What the map reads from one road look (`def/world/road_look*.sii`).
#[derive(Clone, Copy, Default, Debug)]
pub struct RoadLook {
    /// [`road_half_width`] of the look.
    pub half: f32,
    /// Its lane count (both lists) and `s`, for the end merge.
    pub lanes: u32,
    pub s: f32,
    /// From the middle of the innermost lane to the road's node line, metres to the right of
    /// that lane's travel: for the lanes of `lanes_right` and those of `lanes_left`.
    pub to_node_right: f32,
    pub to_node_left: f32,
}

/// [`RoadLook`] per look of the graph, in the graph's look order. A look the files do not
/// define (none should be missing) is drawn by its lane counts alone.
pub fn road_looks(vfs: &Vfs, graph: &Graph) -> Vec<RoadLook> {
    let num = |u: &wts_formats::sii::Unit, key: &str| u.get(key).and_then(|v| v.trim().parse::<f32>().ok());
    // The sideways shift of a lane: the first number of its `lane_offsets_*[]` entry, as the lane graph places it.
    let shift = |u: &wts_formats::sii::Unit, key: &str| {
        if !wts_nav::build::APPLY_LANE_SHIFTS {
            return 0.0;
        }
        u.all(key).next().and_then(|v| v.trim().trim_start_matches('(').split(',').next().and_then(|x| x.trim().parse::<f64>().ok())).unwrap_or(0.0)
    };
    let mut by_name: std::collections::HashMap<String, (Option<f32>, Option<f32>, f64, f64)> = std::collections::HashMap::new();
    for (token, u) in wts_formats::defs::definitions(vfs, "def/world", "road_look") {
        by_name.insert(token, (num(&u, "ui_map_median_width"), num(&u, "road_offset"), shift(&u, "lane_offsets_right"), shift(&u, "lane_offsets_left")));
    }
    graph
        .looks
        .iter()
        .map(|l| {
            let (median, offset, shift_right, shift_left) = by_name.get(graph.name(l.name)).copied().unwrap_or((None, Some(l.offset), 0.0, 0.0));
            let (right, left) = (usize::from(l.lanes_right), usize::from(l.lanes_left));
            let road_offset = f64::from(offset.unwrap_or(0.0));
            let inner = |same: usize, other: usize, shift: f64| -wts_nav::build::lane_offset(1.0, 0, same, other > 0, road_offset, shift) as f32;
            let lanes = u32::from(l.lanes_left) + u32::from(l.lanes_right);
            RoadLook { half: road_half_width(lanes, median, offset), lanes, s: road_s(median, offset), to_node_right: inner(right, left, shift_right), to_node_left: inner(left, right, shift_left) }
        })
        .collect()
}

/// No road item joins this end.
const NO_LOOK: u16 = u16::MAX;

/// What the map's road bands are built from: the looks, the road look joined to each end of each
/// road item (for the end merge), whether secret roads are dashed, and the prefab colours.
pub struct RoadMap {
    pub looks: Vec<RoadLook>,
    /// Per map item: the look of the road item at its start node and at its end node, [`NO_LOOK`] for none.
    ends: Vec<[u16; 2]>,
    /// `full_detail[L]` for the mini-map levels (4.8: true for all four in stock): a secret road's fill
    /// is in dash blocks (gps-map-draw.md R1). Every other road and prefab is one solid fill.
    pub full_detail: bool,
    /// Road and prefab polygon colours (P4).
    pub style: MapStyle,
    /// Prefab map lines by the sector cell of their middle, polygons by that of their first corner.
    lines_in: HashMap<(i32, i32), Vec<u32>>,
    polys_in: HashMap<(i32, i32), Vec<u32>>,
}

/// The one [`RoadMap`] of the run: the route advisor and the cab's GPS screen draw from it.
static SHARED: std::sync::OnceLock<Arc<RoadMap>> = std::sync::OnceLock::new();

impl RoadMap {
    pub fn new(vfs: &Vfs, graph: &Graph, style: &MapStyle) -> RoadMap {
        let items = graph.edges.iter().map(|e| e.item).max().map_or(0, |m| m as usize + 1);
        let mut ends = vec![[NO_LOOK; 2]; items];
        // A lane that runs on into another road item's lane: the two items share that node. A lane
        // with the item's direction ends at the item's end node; a reversed one at its start node.
        for e in graph.edges.iter() {
            if e.kind != kind::ROAD {
                continue;
            }
            for &f in &graph.succ[e.succ_start as usize..e.succ_start as usize + usize::from(e.succ_count)] {
                let Some(f) = graph.edges.get(f as usize) else { continue };
                if f.kind != kind::ROAD || f.item == e.item {
                    continue;
                }
                let e_side = usize::from(e.flags & eflag::REVERSE == 0);
                let f_side = usize::from(f.flags & eflag::REVERSE != 0);
                ends[e.item as usize][e_side] = f.def;
                ends[f.item as usize][f_side] = e.def;
            }
        }
        let mut lines_in: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, l) in graph.map_lines.iter().enumerate() {
            lines_in.entry(sector_of([(l.a[0] + l.b[0]) * 0.5, (l.a[1] + l.b[1]) * 0.5])).or_default().push(i as u32);
        }
        let mut polys_in: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, q) in graph.map_polys.iter().enumerate() {
            if let Some(p) = graph.map_poly_pts.get(q.first as usize) {
                polys_in.entry(sector_of(*p)).or_default().push(i as u32);
            }
        }
        RoadMap { looks: road_looks(vfs, graph), ends, full_detail: style.full_detail[..MINI_STEPS].iter().all(|d| *d), style: *style, lines_in, polys_in }
    }

    /// The run's shared map (built on first use; the lane graph does not change during a run).
    pub fn shared(vfs: &Vfs, graph: &Graph, style: &MapStyle) -> Arc<RoadMap> {
        SHARED.get_or_init(|| Arc::new(RoadMap::new(vfs, graph, style))).clone()
    }

    /// The half widths of road item `item` of look `look` at its start and end ([`item_half_width`]).
    fn half(&self, item: u32, look: u16) -> Option<[f32; 2]> {
        let own = self.looks.get(usize::from(look))?;
        let end = self.ends.get(item as usize).copied().unwrap_or([NO_LOOK; 2]);
        let far = |i: usize| self.looks.get(usize::from(end[i]));
        Some(item_half_width(own, far(0), far(1)))
    }

    /// The half width of one end of a prefab map line (gps-map-draw.md P2): an auto-size point at a
    /// road takes the road rule on the larger lane count and the larger `s` of the road looks at its
    /// node; every other point the size and offset fields of its visual flags.
    pub fn point_half(&self, visual: u32, looks: [u16; 2]) -> f32 {
        let mut found: Option<(u32, f32)> = None;
        for l in looks.iter().filter_map(|&l| self.looks.get(usize::from(l))) {
            found = Some(found.map_or((l.lanes, l.s), |(n, s)| (n.max(l.lanes), s.max(l.s))));
        }
        found.map_or_else(|| mapshape::half_width(visual), |(n, s)| width_rule(n, s))
    }

    /// The fill colour of a prefab polygon of visual flags `visual` (P4): by its kind bit (17 light,
    /// 18 dark, 19 green, the first set), else the road colour; the discovered pair when `discovered`.
    pub fn poly_color(&self, visual: u32, discovered: bool) -> Option<[u8; 4]> {
        let k = (17..20).position(|b| visual >> b & 1 != 0);
        match (k, discovered) {
            (Some(k), false) => self.style.area[k],
            (Some(k), true) => self.style.area_discovered[k],
            (None, false) => Some(self.style.road),
            (None, true) => Some(self.style.discovered),
        }
    }
}

/// One prefab map polygon on the map (P3): four corners in walk order (metres, x east, z south).
#[derive(Clone, Copy, Debug)]
pub struct MapQuad {
    pub pts: [[f32; 2]; 4],
    pub visual: u32,
    pub item: u32,
}

/// The cell of the map sector a point lies in.
fn sector_of(p: [f64; 2]) -> (i32, i32) {
    ((p[0] / SECTOR_SIZE).floor() as i32, (p[1] / SECTOR_SIZE).floor() as i32)
}

/// The line set for a lane graph, and where each sector's segments are in it (gps-map-draw.md):
/// one band per road item ([`item_segments`]), one stroke per pair of neighbouring prefab map points
/// ([`prefab_segments`], in the sector of the stroke's middle), secret roads last in each sector's
/// range ([`SectorRange::dashed`]); and the prefab polygons, in the sector of their first corner.
pub fn build_segments(graph: &Graph, roads: &RoadMap, style: &MapStyle) -> (Vec<MapSeg>, Vec<SectorRange>, Vec<MapQuad>) {
    let mut out: Vec<MapSeg> = Vec::with_capacity(graph.edges.len() + graph.map_lines.len());
    let mut pts: Vec<[f32; 2]> = Vec::new();
    let mut scratch: Vec<[f32; 2]> = Vec::new();
    let mut cells: Vec<(i32, i32)> = graph.sectors.iter().map(|s| (s.x, s.z)).collect();
    let known: std::collections::HashSet<(i32, i32)> = cells.iter().copied().collect();
    let mut extra: Vec<(i32, i32)> = roads.lines_in.keys().chain(roads.polys_in.keys()).copied().filter(|c| !known.contains(c)).collect();
    extra.sort_unstable();
    extra.dedup();
    cells.extend(extra);
    let mut ranges = Vec::with_capacity(cells.len());
    let mut quads = Vec::with_capacity(graph.map_polys.len());
    for (si, &(x, z)) in cells.iter().enumerate() {
        let first = out.len() as u32;
        let edges = graph.sectors.get(si).map_or(0..0, |s| s.edge_start..s.edge_start + s.edge_count);
        for e in edges.clone() {
            if graph.edges[e as usize].map_flags() & mflag::ROAD_SECRET == 0 {
                item_segments(graph, roads, e, style.road, &mut out, &mut pts, &mut scratch);
            }
        }
        sector_lines(graph, roads, (x, z), style.road, &mut out);
        let dashed_from = out.len();
        for e in edges {
            if graph.edges[e as usize].map_flags() & mflag::ROAD_SECRET != 0 {
                item_segments(graph, roads, e, style.road, &mut out, &mut pts, &mut scratch);
            }
        }
        let poly_first = quads.len() as u32;
        sector_quads(graph, roads, (x, z), &mut quads);
        ranges.push(SectorRange { x, z, first, count: out.len() as u32 - first, dashed: (out.len() - dashed_from) as u32, poly_first, poly_count: quads.len() as u32 - poly_first });
    }
    (out, ranges, quads)
}

/// The four corners of a prefab polygon as f32 map metres.
pub fn map_quad(graph: &Graph, q: &wts_nav::MapPoly) -> Option<MapQuad> {
    let c = graph.map_poly_pts.get(q.first as usize..q.first as usize + 4)?;
    Some(MapQuad { pts: [0, 1, 2, 3].map(|k| [c[k][0] as f32, c[k][1] as f32]), visual: q.visual, item: q.item })
}

/// Appends one prefab map line as a band (P1, P2): its half width runs linearly from one end's to the other's.
fn line_segment(roads: &RoadMap, l: &wts_nav::MapLine, color: [u8; 4], out: &mut Vec<MapSeg>) {
    let (a, b) = ([l.a[0] as f32, l.a[1] as f32], [l.b[0] as f32, l.b[1] as f32]);
    if a == b {
        return;
    }
    out.push(MapSeg { a, b, half_width: roads.point_half(l.visual[0], l.looks[0]), half_end: roads.point_half(l.visual[1], l.looks[1]), color });
}

/// Appends the map lines of prefab item `item` in `color` (driven prefabs come from here, driven.rs).
pub fn prefab_segments(graph: &Graph, roads: &RoadMap, item: u32, color: [u8; 4], out: &mut Vec<MapSeg>) {
    for l in graph.map_lines_of(item) {
        line_segment(roads, l, color, out);
    }
}

/// Appends the thinned segments of the polyline `pts`, as it is, its half width running linearly
/// from `half[0]` at the first point to `half[1]` at the last by length (each segment carries the
/// width at both its ends, so there is no step).
fn thin(pts: &[[f32; 2]], half: [f32; 2], color: [u8; 4], out: &mut Vec<MapSeg>) {
    let dist = |a: [f32; 2], b: [f32; 2]| (b[0] - a[0]).hypot(b[1] - a[1]);
    let total: f32 = pts.windows(2).map(|w| dist(w[0], w[1])).sum();
    let (mut anchor, mut done) = (0, 0.0f32);
    while anchor + 1 < pts.len() {
        let mut end = anchor + 1;
        'grow: while end + 1 < pts.len() {
            let (a, b) = (pts[anchor], pts[end + 1]);
            let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
            let len = (dx * dx + dz * dz).sqrt().max(1e-6);
            for p in &pts[anchor + 1..=end] {
                if ((p[0] - a[0]) * dz - (p[1] - a[1]) * dx).abs() / len > THIN {
                    break 'grow;
                }
            }
            end += 1;
        }
        let len: f32 = pts[anchor..=end].windows(2).map(|w| dist(w[0], w[1])).sum();
        let at = |d: f32| if total > 0.0 { half[0] + (half[1] - half[0]) * d / total } else { half[0] };
        out.push(MapSeg { a: pts[anchor], b: pts[end], half_width: at(done), half_end: at(done + len), color });
        done += len;
        anchor = end;
    }
}

/// Appends the dash blocks ([`dash_blocks`]) of the polyline `line`, each thinned, built in `piece`.
/// The blocks are fractions of the polyline's length, so on a curve they follow the curve.
fn dashed(line: &[[f32; 2]], dashes: bool, half: [f32; 2], color: [u8; 4], out: &mut Vec<MapSeg>, piece: &mut Vec<[f32; 2]>) {
    if line.len() < 2 {
        return;
    }
    let seg = |i: usize| (line[i + 1][0] - line[i][0]).hypot(line[i + 1][1] - line[i][1]);
    let total: f32 = (0..line.len() - 1).map(seg).sum();
    let point = |i: usize, acc: f32, d: f32| {
        let l = seg(i);
        let f = if l > 0.0 { ((d - acc) / l).clamp(0.0, 1.0) } else { 0.0 };
        [line[i][0] + (line[i + 1][0] - line[i][0]) * f, line[i][1] + (line[i + 1][1] - line[i][1]) * f]
    };
    // The segment the walk is on, and the length before it.
    let (mut i, mut acc) = (0usize, 0.0f32);
    for (t0, t1) in dash_blocks(total, dashes) {
        let (d0, d1) = (t0 * total, t1 * total);
        while i + 2 < line.len() && acc + seg(i) < d0 {
            acc += seg(i);
            i += 1;
        }
        piece.clear();
        piece.push(point(i, acc, d0));
        while i + 2 < line.len() && acc + seg(i) < d1 {
            acc += seg(i);
            i += 1;
            piece.push(line[i]);
        }
        piece.push(point(i, acc, d1));
        let at = |t: f32| half[0] + (half[1] - half[0]) * t;
        thin(piece, [at(t0), at(t1)], color, out);
    }
}

/// Appends what the map draws for one lane of the graph in `color` (driven roads come from here
/// too, driven.rs). A road item is one band on its node line, its [`RoadMap::half`] to each side
/// (hud-complete.md 4.8: the emitted fill pairs run straight across the whole road), solid, or in
/// dash blocks ([`dash_blocks`]) when the road is secret (gps-map-draw.md R1); it is drawn from the
/// innermost lane of `lanes_right` (of `lanes_left` on a road that has none on the right). A prefab
/// lane draws nothing: prefabs are drawn from their map points ([`prefab_segments`]).
pub fn item_segments(graph: &Graph, roads: &RoadMap, e: u32, color: [u8; 4], out: &mut Vec<MapSeg>, pts: &mut Vec<[f32; 2]>, scratch: &mut Vec<[f32; 2]>) {
    let edge = &graph.edges[e as usize];
    if edge.kind != kind::ROAD || edge.flags & eflag::NOT_ROAD_LANE != 0 || edge.flags & (eflag::MAIN | eflag::FROM_MAIN | eflag::TO_MAIN) == 0 {
        return;
    }
    let (look, info) = (roads.looks.get(usize::from(edge.def)), graph.looks.get(usize::from(edge.def)));
    let reverse = edge.flags & eflag::REVERSE != 0;
    if edge.lane != 0 || reverse != info.is_some_and(|l| l.lanes_right == 0) {
        return;
    }
    let origin = graph.origin(edge.sector);
    pts.clear();
    pts.extend(graph.local_points(e).iter().map(|p| [(origin[0] + f64::from(p[0])) as f32, (origin[1] + f64::from(p[2])) as f32]));
    let lanes = info.map_or(1, |l| u32::from(l.lanes_left) + u32::from(l.lanes_right));
    let half = roads.half(edge.item, edge.def).unwrap_or_else(|| [road_half_width(lanes, None, None); 2]);
    // The points of a REVERSE lane run from the item's end node to its start node.
    let half = if reverse { [half[1], half[0]] } else { half };
    let to_node = look.map_or(0.0, |l| if reverse { l.to_node_left } else { l.to_node_right });
    let mirror = if edge.flags & eflag::LEFT_HAND != 0 { -1.0 } else { 1.0 };
    // The node line in `scratch`; `pts` then holds one dash block at a time.
    offset(pts, mirror * to_node, scratch);
    dashed(scratch, road_dashes(roads.full_detail, edge.map_flags()), half, color, out, pts);
}

/// Whether a road item's fill is cut into dash blocks (gps-map-draw.md R1): only a secret road (item
/// flag bit 16), and only on a map mode whose `full_detail` is set. Every other road is one solid fill.
pub fn road_dashes(full_detail: bool, map_flags: u8) -> bool {
    full_detail && map_flags & mflag::ROAD_SECRET != 0
}

/// Appends the prefab map lines whose middle lies in sector cell `cell`.
pub fn sector_lines(graph: &Graph, roads: &RoadMap, cell: (i32, i32), color: [u8; 4], out: &mut Vec<MapSeg>) {
    for &i in roads.lines_in.get(&cell).map_or(&[][..], |v| &v[..]) {
        line_segment(roads, &graph.map_lines[i as usize], color, out);
    }
}

/// Appends the prefab polygons whose first corner lies in sector cell `cell`.
pub fn sector_quads(graph: &Graph, roads: &RoadMap, cell: (i32, i32), quads: &mut Vec<MapQuad>) {
    for &i in roads.polys_in.get(&cell).map_or(&[][..], |v| &v[..]) {
        quads.extend(map_quad(graph, &graph.map_polys[i as usize]));
    }
}

/// The sector cells that hold prefab map lines or polygons.
pub fn shape_cells(roads: &RoadMap) -> impl Iterator<Item = (i32, i32)> + '_ {
    roads.lines_in.keys().chain(roads.polys_in.keys()).copied()
}

/// Starts the city loader. The list appears in `cities` when it is done.
pub fn load_cities(vfs: Arc<Vfs>, game: PathBuf, cities: Arc<Mutex<Vec<City>>>) {
    let cache = wts_nav::cache::path_for(&game).ok().map(|p| p.with_extension("cities2"));
    let _ = std::thread::Builder::new().name("ui-cities".into()).spawn(move || {
        let parse = |text: &str| -> Vec<City> {
            text.lines()
                .filter_map(|l| {
                    let mut p = l.split('\t');
                    Some(City { name: p.next()?.to_string(), x: p.next()?.parse().ok()?, z: p.next()?.parse().ok()? })
                })
                .collect()
        };
        if let Some(found) = cache.as_deref().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse(&t)).filter(|c| !c.is_empty()) {
            *cities.lock().unwrap() = found;
            return;
        }
        let list = read_cities(&vfs);
        if let Some(p) = cache.as_deref().filter(|_| !list.is_empty()) {
            let text: String = list.iter().map(|c| format!("{}\t{}\t{}\n", c.name, c.x, c.z)).collect();
            let _ = write_cache(p, &text);
        }
        *cities.lock().unwrap() = list;
    });
}

fn write_cache(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)
}

/// One entry per city: the name from `/def/city.sii`, the place from the
/// middle of the map's city areas.
fn read_cities(vfs: &Vfs) -> Vec<City> {
    let jobs = wts_jobs::Jobs::new(4);
    let Ok(areas) = wts_nav::build::cities(vfs, &jobs, "") else { return Vec::new() };
    // `/def/city.sii` and every `/def/city.<dlc>.sii` (each includes one file per city).
    // Localized name via the locale table, plain `city_name` as fallback (crate::city_names).
    let locale = super::screen::Locale::load(vfs);
    let names: std::collections::HashMap<String, String> = wts_formats::defs::definitions(vfs, "/def", "city").into_iter().map(|(token, u)| (token, crate::city_names::CityNames::from_unit(&u).display(&locale))).filter(|(_, n)| !n.is_empty()).collect();
    if std::env::var("OTS_UI_DEBUG").is_ok_and(|v| v == "1") {
        println!("ots ui: {} city names, {} city areas", names.len(), areas.len());
    }
    let mut out: Vec<(String, f64, f64, f64)> = Vec::new();
    for (token, p) in areas {
        match out.last_mut().filter(|c| c.0 == token) {
            Some(c) => (c.1, c.2, c.3) = (c.1 + p[0], c.2 + p[2], c.3 + 1.0),
            None => out.push((token, p[0], p[2], 1.0)),
        }
    }
    out.into_iter()
        .map(|(token, x, z, n)| {
            // A city without a name in the file shows its token, capitalized.
            let name = names.get(&token).cloned().unwrap_or_else(|| {
                let t = token.replace('_', " ");
                let mut c = t.chars();
                c.next().map_or(String::new(), |f| f.to_ascii_uppercase().to_string() + c.as_str())
            });
            City { name: name.chars().filter(char::is_ascii).collect(), x: (x / n) as f32, z: (z / n) as f32 }
        })
        .collect()
}

/// The turn that puts the direction (`fx`, `fz`) up on the map.
pub fn heading_up(fx: f32, fz: f32) -> f32 {
    -std::f32::consts::FRAC_PI_2 - fz.atan2(fx)
}

/// Draws an image turned by `turn` radians (clockwise) around its middle at `at`.
pub fn turned(o: &mut Overlay, img: &Img, at: [f32; 2], size: [f32; 2], turn: f32) {
    let (c, s) = (turn.cos(), turn.sin());
    let corner = |x: f32, y: f32| [at[0] + x * c - y * s, at[1] + x * s + y * c];
    let (hw, hh) = (size[0] * 0.5, size[1] * 0.5);
    for (atlas, tint) in img.layers.iter().flatten() {
        o.image_corners(*atlas, [corner(-hw, -hh), corner(hw, -hh), corner(-hw, hh), corner(hw, hh)], [0.0, 0.0, 1.0, 1.0], *tint);
    }
}

/// Mini-map zoom levels (hud-complete.md 4.7: F5 steps +1 mod 4; they index the map-data arrays).
pub const MINI_STEPS: usize = 4;
/// The level a new game shows (4.7: default 1).
pub const MINI_START: usize = 1;
/// The map widget's frustum (4.8 "Projection" [code], confirmed by the live projection dump):
/// tan of 40 degrees is the horizontal half angle while the widget is narrower than 4:3, and
/// 3/4 of it the vertical half angle once it is 4:3 or wider.
const MINI_TAN_HALF: f32 = 0.839_099_6;
/// The far plane is this far past the camera distance (4.8: far = `zoom_uplift` + 1000).
pub const MINI_FAR_PAST: f32 = 1000.0;
/// Scale on `road_size_factor[L]` (4.8 zoom state: S = `road_size_factor[L]` x 0.85).
const MINI_ROAD_SCALE: f32 = 0.85;

/// The mini-map camera at one zoom level (4.8 "Camera per level"), placed on a map rectangle of
/// `size` window pixels with the truck at its middle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MiniCamera {
    /// Levels 0 and 1 look down at the truck at the pitch; 2 and 3 look straight down.
    pub tilted: bool,
    /// Eye to truck, metres: `zoom_uplift[L]` (the eye height for the flat levels).
    pub distance: f32,
    /// Focal length, pixels.
    pub focal: f32,
    /// [`LineView`] fields: pixels per metre at the truck, depth per ground pixel, squeeze, far depth.
    pub zoom: f32,
    pub tilt: f32,
    pub squeeze: f32,
    pub far: f32,
    /// Road widths' scale S.
    pub road_scale: f32,
}

/// [`MiniCamera`] for `level` (0..3) on a map rectangle `size` pixels wide and high.
pub fn mini_camera(style: &MapStyle, level: usize, size: [f32; 2]) -> MiniCamera {
    let level = level.min(MINI_STEPS - 1);
    let distance = style.uplift[level];
    let focal = if size[0] >= size[1] * 4.0 / 3.0 { size[1] * 0.5 / (MINI_TAN_HALF * 0.75) } else { size[0] * 0.5 / MINI_TAN_HALF };
    let road_scale = style.road_factor[level] * MINI_ROAD_SCALE;
    // The level is the camera mode: below 2 the tilted camera, else the flat one.
    if level < 2 {
        let (sin, cos) = style.pitch.to_radians().sin_cos();
        MiniCamera { tilted: true, distance, focal, zoom: focal / distance, tilt: cos / focal, squeeze: sin, far: (distance + MINI_FAR_PAST) / distance, road_scale }
    } else {
        MiniCamera { tilted: false, distance, focal, zoom: focal / distance, tilt: 0.0, squeeze: 1.0, far: f32::INFINITY, road_scale }
    }
}

/// The turn of the mini-map: levels 0 and 1 put the truck's heading up; the flat levels 2 and 3
/// are north-up, screen top = world -z, whatever the heading (4.8, the dumped flat orientation).
pub fn mini_turn(cam: &MiniCamera, forward: [f32; 2]) -> f32 {
    if cam.tilted { heading_up(forward[0], forward[1]) } else { 0.0 }
}

/// The route band's half width before the scale S (4.8 "Route band": K is 13.5 for mode 1 and
/// 6.75 for modes 0, 2 and 3).
pub fn route_half_width(level: usize) -> f32 {
    if level == 1 { 13.5 } else { 6.75 }
}

impl MapData {
    /// The mini-map: roads around `pos` seen by the map widget's camera at zoom `level`
    /// ([`mini_camera`]), the truck's direction up the window, clipped to `rect`.
    /// `u` is pixels per design unit.
    #[allow(clippy::too_many_arguments)]
    pub fn mini(&self, o: &mut Overlay, rect: [f32; 4], pos: [f64; 3], forward: [f32; 2], level: usize, u: f32, arrow: Option<&Img>, roads: &RoadMap, seen: &dyn Fn(u32) -> bool) {
        let cam = mini_camera(&self.style, level, [rect[2], rect[3]]);
        let sin = cam.squeeze;
        // The camera looks at the truck, which so lands in the middle of the map rectangle.
        let origin = [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5];
        let view = LineView {
            clip: rect,
            origin,
            center: [pos[0] as f32, pos[2] as f32],
            // Levels 0 and 1 turn the truck's heading up; the flat levels are north-up, screen top = world -z (4.8, orientation dump).
            turn: mini_turn(&cam, forward),
            zoom: cam.zoom,
            width_scale: cam.road_scale,
            min_half_px: 0.0,
            // Stock fills its roads in one flat color with no outline (4.8: the outline flag is clear).
            grow_px: 0.0,
            over: [0; 4],
            tilt: cam.tilt,
            squeeze: cam.squeeze,
            far: cam.far,
            // Fill pairs end at the item ends (4.8): no reach past a segment end.
            end_reach: 0.0,
        };
        // Sectors reach out to the far plane (tilted) or past the rectangle's corners (flat).
        let reach = f64::from(if cam.tilted { cam.distance + MINI_FAR_PAST } else { rect[2].hypot(rect[3]) * 0.5 / cam.zoom }) + 60.0;
        let near = |s: &SectorRange| {
            let (x0, z0) = (f64::from(s.x) * SECTOR_SIZE, f64::from(s.z) * SECTOR_SIZE);
            let dx = (x0 - pos[0]).max(pos[0] - x0 - SECTOR_SIZE).max(0.0);
            let dz = (z0 - pos[2]).max(pos[2] - z0 - SECTOR_SIZE).max(0.0);
            dx * dx + dz * dz < reach * reach
        };
        // Prefab polygons under the strokes (gps-map-draw.md P3, P4); one whose corners do not all project is skipped.
        o.clip(Some(rect));
        for s in self.sectors.iter().filter(|s| s.poly_count > 0 && near(s)) {
            for q in &self.quads[s.poly_first as usize..(s.poly_first + s.poly_count) as usize] {
                if let [Some(a), Some(b), Some(c), Some(d)] = q.pts.map(|p| view.window(view.ground(p))) {
                    // Walk order a b c d around the shape; the quad takes top left, top right, bottom left, bottom right.
                    if let Some(color) = roads.poly_color(q.visual, seen(q.item)) {
                        o.solid([a, b, d, c], color);
                    }
                }
            }
        }
        o.clip(None);
        for s in self.sectors.iter().filter(|s| s.count > 0 && near(s)) {
            // Secret roads are last in the range (`dashed`), so they lie over the rest.
            o.lines(s.first, s.count, &view);
        }
        // Roads the truck has driven, over the gray (driven.rs).
        o.added_lines(0, o.added_line_count(), &view);
        // The route band: S x K to each side of the route path, in world units (4.8).
        super::route::draw(o, &view, route_half_width(level) * cam.road_scale * cam.zoom, 2.5 * u); // freight hook (ui/route.rs): the job's route
        // Road shields (gps-map-draw.md GPS-SH1 to SH3): the level is the mode. Their place in the layer order is unread.
        self.shields.draw(o, &view, rect, level, u);
        if let Some(img) = arrow {
            // The arrow and its halo lie on the ground, so the tilt flattens them.
            let size = 41.0 * u;
            // On a north-up map the arrow turns with the truck.
            turned(o, img, origin, [size * img.natural[0] / img.natural[1].max(1.0), size * sin], mini_turn(&cam, forward) - heading_up(forward[0], forward[1]));
        }
    }
}

/// Metres per design unit of the world map's flat camera at `mode` (4 to 7): the camera height `zoom_uplift[mode]` seen through the
/// map widget's frustum ([`mini_camera`]) on a window `window` pixels wide with `u` pixels per design unit.
fn world_scale(style: &MapStyle, mode: usize, window: (f32, f32), u: f32) -> f64 {
    let focal = if window.0 >= window.1 * 4.0 / 3.0 { window.1 * 0.5 / (MINI_TAN_HALF * 0.75) } else { window.0 * 0.5 / MINI_TAN_HALF };
    f64::from(u) * f64::from(style.uplift[mode.min(7)]) / f64::from(focal)
}

/// The full-screen map (M).
pub struct WorldMap {
    pub open: bool,
    /// World point in the middle of the window.
    center: [f64; 2],
    /// Metres per design unit.
    scale: f64,
    placed: bool,
    /// The map mode, 4 to 7 (GPS-BM1): the zoom is the mode.
    mode: usize,
    /// `g_world_map_zoom`: written back when the map closes and read when it opens (GPS-BM2). A new profile stores 0; the
    /// profile file itself is not wired to it yet.
    saved_zoom: i64,
    /// The scale of the mode is set at the next `input`, which knows the window.
    snap: bool,
}

impl WorldMap {
    pub fn new() -> WorldMap {
        WorldMap { open: false, center: [0.0, 0.0], scale: 40.0, placed: false, mode: 7, saved_zoom: 0, snap: false }
    }

    /// The map mode shields and icons are drawn with.
    pub fn mode(&self) -> usize {
        self.mode
    }

    /// Opens or closes it. Opening centers on the truck and takes the saved mode (GPS-BM2); closing saves the mode.
    pub fn toggle(&mut self, pos: [f64; 3]) {
        self.open = !self.open;
        if self.open {
            self.center = [pos[0], pos[2]];
            if !self.placed {
                self.mode = super::map_icons::world_start_mode(self.saved_zoom);
                self.snap = true;
                self.placed = true;
            }
        } else {
            self.saved_zoom = self.mode as i64;
        }
    }

    /// Freight hook: opens or closes the map on a given view (the job's scripted pictures).
    pub fn show(&mut self, open: bool, center: [f64; 2], scale: f64) {
        (self.open, self.center, self.scale, self.placed) = (open, center, scale, true);
    }

    /// Moves the view `east` and `south` metres and sets the scale (for pictures).
    pub fn place(&mut self, east: f64, south: f64, scale: f64) {
        self.center = [self.center[0] + east, self.center[1] + south];
        self.scale = scale;
    }

    /// Pans by a drag in pixels and zooms by wheel steps around the cursor.
    pub fn input(&mut self, style: &MapStyle, window: (f32, f32), u: f32, drag: [f32; 2], wheel: f32, cursor: [f32; 2]) {
        let m_per_px = self.scale / f64::from(u);
        self.center[0] -= f64::from(drag[0]) * m_per_px;
        self.center[1] -= f64::from(drag[1]) * m_per_px;
        // One step of the zoom buttons or the wheel is one mode within 4 to 7 (GPS-BM3); the scale is the mode's flat camera.
        let stepped = if wheel > 0.0 {
            super::map_icons::world_zoom_in(self.mode)
        } else if wheel < 0.0 {
            super::map_icons::world_zoom_out(self.mode)
        } else {
            self.mode
        };
        if std::mem::take(&mut self.snap) || stepped != self.mode {
            self.mode = stepped;
            let new = world_scale(style, self.mode, window, u);
            let off = [f64::from(cursor[0] - window.0 * 0.5), f64::from(cursor[1] - window.1 * 0.5)];
            // The world point under the cursor stays under it.
            if wheel != 0.0 {
                self.center[0] += off[0] * (self.scale - new) / f64::from(u);
                self.center[1] += off[1] * (self.scale - new) / f64::from(u);
            }
            self.scale = new;
        }
    }

    /// Draws the map over the whole window.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, o: &mut Overlay, data: &MapData, window: (f32, f32), u: f32, pos: [f64; 3], forward: [f32; 2], font: Option<&Font>, arrow: Option<&Img>) {
        let (w, h) = window;
        o.rect(0.0, 0.0, w, h, [38, 40, 44, 255]);
        let zoom = (f64::from(u) / self.scale) as f32;
        let origin = [w * 0.5, h * 0.5];
        // Far out, roads are drawn wider than they are, by the game's factors.
        let far = ((self.scale.ln() - 2.0f64.ln()) / (150.0f64.ln() - 2.0f64.ln())).clamp(0.0, 1.0) as f32;
        let mut view = LineView {
            clip: [0.0, 0.0, w, h],
            origin,
            center: [self.center[0] as f32, self.center[1] as f32],
            turn: 0.0,
            zoom,
            width_scale: data.style.road_factor[4] + (data.style.road_factor[7] - data.style.road_factor[4]) * far,
            min_half_px: 0.75 * u,
            grow_px: (1.0 * u).max(1.0),
            over: [data.style.outline[0], data.style.outline[1], data.style.outline[2], 255],
            tilt: 0.0,
            squeeze: 1.0,
            far: f32::INFINITY,
            end_reach: 0.6,
        };
        // Only the sectors in the window are drawn, as runs of neighbors in the
        // line set; a view of more runs than fit draws the whole set.
        let half = [f64::from(w) * 0.5 / f64::from(zoom), f64::from(h) * 0.5 / f64::from(zoom)];
        let mut runs = [(0u32, 0u32); 40];
        let mut n = 0;
        for s in &data.sectors {
            let (x0, z0) = (f64::from(s.x) * SECTOR_SIZE, f64::from(s.z) * SECTOR_SIZE);
            let seen = s.count > 0 && x0 < self.center[0] + half[0] && x0 + SECTOR_SIZE > self.center[0] - half[0] && z0 < self.center[1] + half[1] && z0 + SECTOR_SIZE > self.center[1] - half[1];
            if !seen {
                continue;
            }
            if n > 0 && runs[n - 1].0 + runs[n - 1].1 == s.first {
                runs[n - 1].1 += s.count;
            } else if n < runs.len() {
                runs[n] = (s.first, s.count);
                n += 1;
            } else {
                runs[0] = (0, data.total);
                n = 1;
                break;
            }
        }
        // Far out a road is a pixel or two wide and its outline would only darken it.
        let passes = if self.scale > 30.0 { 1..2 } else { 0..2 };
        for pass in passes {
            if pass == 1 {
                view.grow_px = 0.0;
                view.over = [0; 4];
            }
            for &(first, count) in &runs[..n] {
                o.lines(first, count, &view);
            }
        }
        o.added_lines(0, o.added_line_count(), &view); // roads the truck has driven (driven.rs)
        super::route::draw(o, &view, (LANE * 0.5 * view.width_scale * view.zoom + u).max(3.0 * u), 3.0 * u); // freight hook (ui/route.rs): the job's route
        // Road shields with the map's mode (GPS-BM1, GPS-SH1 to SH3); their place in the layer order is unread.
        data.shields.draw(o, &view, [0.0, 0.0, w, h], self.mode, u);
        let to_px = |x: f64, z: f64| [origin[0] +((x - self.center[0]) * f64::from(zoom)) as f32, origin[1] + ((z - self.center[1]) * f64::from(zoom)) as f32];
        if let Some(font) = font {
            let px = font.scale * u * 1.05;
            let line = font.vert_span * px;
            // Names that would sit on a name already placed are left out.
            let mut placed = [[0.0f32; 4]; 160];
            let mut which = [0u16; 160];
            let mut n = 0;
            if let Ok(cities) = data.cities.try_lock() {
                for (i, c) in cities.iter().enumerate().take(usize::from(u16::MAX)) {
                    let p = to_px(f64::from(c.x), f64::from(c.z));
                    if p[0] < -100.0 || p[1] < -30.0 || p[0] > w + 100.0 || p[1] > h + 30.0 {
                        continue;
                    }
                    let tw = font.width(px, &c.name);
                    let r = [p[0] - tw * 0.5 - 4.0 * u, p[1] + 5.0 * u, tw + 8.0 * u, line];
                    if placed[..n].iter().any(|q| r[0] < q[0] + q[2] && q[0] < r[0] + r[2] && r[1] < q[1] + q[3] && q[1] < r[1] + r[3]) {
                        continue;
                    }
                    if n == placed.len() {
                        break;
                    }
                    placed[n] = r;
                    which[n] = i as u16;
                    n += 1;
                    let d = (3.0 * u).round();
                    o.rect(p[0] - d - u, p[1] - d - u, 2.0 * (d + u), 2.0 * (d + u), [0, 0, 0, 255]);
                    o.rect(p[0] - d, p[1] - d, 2.0 * d, 2.0 * d, [255, 255, 255, 255]);
                    o.rect(r[0], r[1], r[2], r[3], [20, 22, 26, 170]);
                }
                // The names after every box: one batch of boxes and one of text, not two for each city.
                for (r, i) in placed[..n].iter().zip(which) {
                    font.draw(o, r[0] + 4.0 * u, r[1], px, [255, 255, 255, 255], &cities[usize::from(i)].name);
                }
            }
            let hint = "World map    drag: move    wheel or PageUp / PageDown: zoom    M: close";
            let tw = font.width(px, hint);
            o.rect(12.0 * u, 12.0 * u, tw + 16.0 * u, line + 8.0 * u, [20, 22, 26, 220]);
            font.draw(o, 20.0 * u, 16.0 * u, px, [236, 236, 236, 255], hint);
        }
        if let Some(img) = arrow {
            let size = 26.0 * u;
            let at = to_px(pos[0], pos[2]);
            // North is up here, so the arrow turns with the truck.
            turned(o, img, at, [size * img.natural[0] / img.natural[1].max(1.0), size], -heading_up(forward[0], forward[1]));
        }
    }
}

#[cfg(test)]
mod minimap_tests {
    use super::*;
    use wts_render::overlay::LineView;

    /// Stock `/def/map_data.sii` values (ATS) for the prefab area colours [data].
    fn stock() -> MapStyle {
        MapStyle { road: [0; 4], outline: [0; 4], navigation: [0; 4], discovered: [0; 4], uplift: [50.0, 220.0, 900.0, 4000.0, 1000.0, 5000.0, 18500.0, 45000.0], road_factor: [1.0, 1.0, 1.5, 3.0, 1.0, 1.5, 4.5, 8.0], pitch: 40.0, full_detail: [true, true, true, true, true, true, false, false], area: [Some([115, 115, 115, 255]), Some([51, 51, 51, 255]), Some([115, 115, 115, 255])], area_discovered: [Some([235, 202, 152, 255]), Some([224, 162, 59, 255]), Some([169, 202, 149, 255])], }
    }

    fn view(cam: &MiniCamera, size: [f32; 2]) -> LineView {
        LineView { clip: [0.0, 0.0, size[0], size[1]], origin: [0.0, 0.0], center: [0.0, 0.0], turn: 0.0, zoom: cam.zoom, width_scale: cam.road_scale, min_half_px: 0.0, grow_px: 0.0, over: [0; 4], tilt: cam.tilt, squeeze: cam.squeeze, far: cam.far, end_reach: 0.0 }
    }

    #[test]
    fn s4_8_width_rule_median_width_first() {
        // us_tmpla33: 2 + 2 lanes, ui_map_median_width 4.5, no road_offset: 22.5, the measured half width.
        assert_eq!(road_half_width(4, Some(4.5), None), 22.5);
        // A negative (unset, -1) median width reads road_offset: us_tmpl25 has 1.5.
        assert_eq!(road_half_width(4, Some(-1.0), Some(1.5)), 19.5);
        assert_eq!(road_half_width(4, None, Some(1.5)), 19.5);
        // Neither set: road_offset is 0 (us_tmpl33).
        assert_eq!(road_half_width(4, None, None), 18.0);
    }

    #[test]
    fn s4_8_width_rule_floor_9_and_under_two_lanes() {
        // w = max(n x 4.5 + s, 9), then x 0.75 when n < 2. us_tmpl52 (one lane, neither field): 6.75,
        // full width 13.5, at level 1 (S 0.85) 11.475.
        assert_eq!(road_half_width(1, None, None), 6.75);
        assert!((2.0 * road_half_width(1, None, None) * mini_camera(&stock(), 1, [108.0, 76.0]).road_scale - 11.475).abs() < 1e-4);
        // n = 1: 6.75 while s <= 4.5, else (4.5 + s) x 0.75. n = 0: 6.75 while s <= 9.
        assert_eq!(road_half_width(1, Some(4.5), None), 6.75);
        assert_eq!(road_half_width(1, Some(6.0), None), 7.875);
        assert_eq!(road_half_width(0, None, Some(9.0)), 6.75);
        // Two lanes with no median: the floor, 9.
        assert_eq!(road_half_width(2, None, None), 9.0);
    }

    #[test]
    fn s4_8_amber_width_at_the_four_levels() {
        // 2 x w x S with S = road_size_factor[L] x 0.85: 38.25, 38.25, 57.4, 114.8 world units.
        let style = stock();
        let full: Vec<f32> = (0..4).map(|l| 2.0 * road_half_width(4, Some(4.5), None) * mini_camera(&style, l, [108.0, 76.0]).road_scale).collect();
        for (got, want) in full.iter().zip([38.25, 38.25, 57.375, 114.75]) {
            assert!((got - want).abs() < 1e-3, "{full:?}");
        }
    }

    #[test]
    fn s4_8_camera_per_level() {
        let style = stock();
        let size = [108.0, 76.0];
        for (level, tilted, distance) in [(0, true, 50.0), (1, true, 220.0), (2, false, 900.0), (3, false, 4000.0)] {
            let cam = mini_camera(&style, level, size);
            assert_eq!((cam.tilted, cam.distance), (tilted, distance), "level {level}");
            assert!((cam.zoom - cam.focal / distance).abs() < 1e-6);
            if tilted {
                // Pitch 40, far plane = distance + 1000.
                assert!((cam.squeeze - 40f32.to_radians().sin()).abs() < 1e-6 && (cam.tilt - 40f32.to_radians().cos() / cam.focal).abs() < 1e-7);
                assert!((cam.far * distance - (distance + 1000.0)).abs() < 1e-2);
            } else {
                assert_eq!((cam.tilt, cam.squeeze, cam.far), (0.0, 1.0, f32::INFINITY));
            }
        }
        // F5 steps +1 mod 4 from the default 1: 1, 2, 3, 0, 1 (4.7).
        let order: Vec<usize> = (0..5).map(|i| (MINI_START + i) % MINI_STEPS).collect();
        assert_eq!(order, [1, 2, 3, 0, 1]);
    }

    #[test]
    fn s4_8_projection_equals_the_dump() {
        // The 270 x 190 rectangle at 640x360 (scale 0.4): 108 x 76 px. The dumped projection has
        // x scale 1.1182 and y scale 1.5890, the focal length over the half width and half height.
        let cam = mini_camera(&stock(), 1, [108.0, 76.0]);
        assert!((cam.focal / 38.0 - 1.5890).abs() < 1e-3 && (cam.focal / 54.0 - 1.1182).abs() < 1e-3, "{}", cam.focal);
        // 1280x720: f = 120.8 px, horizon 100.7 px above the truck row (610.4 - 120.8 x tan 40 = 509.1 in 4.8).
        let cam = mini_camera(&stock(), 1, [216.0, 152.0]);
        let v = LineView { far: f32::INFINITY, ..view(&cam, [216.0, 152.0]) };
        assert!((cam.focal - 120.8).abs() < 0.05, "{}", cam.focal);
        let horizon = v.window(v.ground([0.0, -1.0e7])).unwrap()[1];
        assert!((horizon + 101.3).abs() < 0.3, "{horizon}");
    }

    #[test]
    fn s4_8_level_0_band_width_worked_example() {
        // hc-map15 (640x360, level 0): at picture row 289, 16.2 px above the rectangle's centre row
        // 305.2, the projected amber band is 31.4 px wide (62.8 at 1280x720); the picture has 31.
        let cam = mini_camera(&stock(), 0, [108.0, 76.0]);
        let v = view(&cam, [108.0, 76.0]);
        // The ground pixel that lands 16.2 px up: y = g s / (1 - g t).
        let y = -16.2;
        let g = y / (cam.squeeze + y * cam.tilt);
        let w = v.depth([0.0, g]);
        assert!((v.window([0.0, g]).unwrap()[1] - y).abs() < 1e-3);
        let width = 2.0 * road_half_width(4, Some(4.5), None) * cam.road_scale * cam.zoom / w;
        assert!((width - 31.4).abs() < 0.1, "{width}");
    }

    #[test]
    fn s4_8_route_band_half_width() {
        // hw = S x K: level 1 full width 22.95; levels 0, 2, 3: 11.5, 17.2, 34.4.
        let style = stock();
        let full: Vec<f32> = (0..4).map(|l| 2.0 * route_half_width(l) * mini_camera(&style, l, [108.0, 76.0]).road_scale).collect();
        for (got, want) in full.iter().zip([11.475, 22.95, 17.2125, 34.425]) {
            assert!((got - want).abs() < 1e-3, "{full:?}");
        }
    }

    #[test]
    fn s4_8_dash_blocks_worked_example() {
        // One item 510.66 long: n 13, period 39.28, inner blocks and gaps 19.64, end blocks 9.82.
        let len = 510.66;
        let blocks: Vec<(f32, f32)> = dash_blocks(len, true).collect();
        assert_eq!(blocks.len(), 14);
        let metres = |b: (f32, f32)| (b.1 - b.0) * len;
        assert!((metres(blocks[0]) - 9.82).abs() < 0.01 && (metres(blocks[13]) - 9.82).abs() < 0.01, "{blocks:?}");
        for b in &blocks[1..13] {
            assert!((metres(*b) - 19.64).abs() < 0.01);
        }
        // Gap between blocks: half a period; phase fixed to the ends.
        assert!(((blocks[2].0 - blocks[1].1) * len - 19.64).abs() < 0.01);
        assert_eq!((blocks[0].0, blocks[13].1), (0.0, 1.0));
        // A short item still has n = 1: two quarter blocks.
        assert_eq!(dash_blocks(30.0, true).collect::<Vec<_>>(), [(0.0, 0.25), (0.75, 1.0)]);
        // full_detail false (world-map modes 6 and 7): one solid block.
        assert_eq!(dash_blocks(len, false).collect::<Vec<_>>(), [(0.0, 1.0)]);
    }

    #[test]
    fn s4_8_full_detail_dashes_all_four_minimap_levels() {
        assert!(stock().full_detail[..MINI_STEPS].iter().all(|d| *d));
        assert!(!stock().full_detail[6] && !stock().full_detail[7]);
    }

    fn look(lanes: u32, s: f32) -> RoadLook {
        RoadLook { half: width_rule(lanes, s), lanes, s, ..RoadLook::default() }
    }

    #[test]
    fn s4_8_end_merge_takes_max_n_and_max_s_separately() {
        // us_tmpl1 (n 4, s 5.5) joined to us_tmpl2 (n 4, s 10): that end is 18 + 10 = 28.
        assert_eq!(end_half_width(&look(4, 5.5), Some(&look(4, 10.0))), 28.0);
        // us_tmpla33 (n 4, s 4.5) joined to us_tmpl52 (n 1, s 0): n 4, s 4.5, 22.5.
        assert_eq!(end_half_width(&look(1, 0.0), Some(&look(4, 4.5))), 22.5);
        // Separate maxima, not the larger finished width: n 1 s 10 with n 4 s 0 gives 4 x 4.5 + 10.
        assert_eq!(end_half_width(&look(1, 10.0), Some(&look(4, 0.0))), 28.0);
        // No road item at the end (a prefab or the end of the road): no merge.
        assert_eq!(end_half_width(&look(1, 0.0), None), 6.75);
        // Both ends agree: that width. The test road: us_tmpla33 between two us_tmpla33.
        let a33 = look(4, 4.5);
        assert_eq!(item_half_width(&a33, Some(&a33), Some(&a33)), [22.5; 2]);
        // Ends that differ: the spec does not say how the width runs between them yet; own width.
        assert_eq!(item_half_width(&look(4, 5.5), Some(&look(4, 5.5)), Some(&look(4, 10.0))), [23.5, 28.0]);
    }

    #[test]
    fn s4_8_flat_levels_are_north_up() {
        let style = stock();
        let forward = [-0.866, 0.5];
        // Levels 0 and 1: the heading is up. Levels 2 and 3: screen top = world -z at any heading.
        for level in 0..2 {
            assert_eq!(mini_turn(&mini_camera(&style, level, [108.0, 76.0]), forward), heading_up(forward[0], forward[1]));
        }
        for level in 2..4 {
            assert_eq!(mini_turn(&mini_camera(&style, level, [108.0, 76.0]), forward), 0.0);
        }
        // With no turn, a point north of the truck (smaller z) is above it on the screen.
        let cam = mini_camera(&style, 2, [108.0, 76.0]);
        let v = view(&cam, [108.0, 76.0]);
        assert!(v.window(v.ground([0.0, -100.0])).unwrap()[1] < 0.0);
    }

    #[test]
    fn s4_8_a_straight_item_is_cut_into_its_dash_blocks() {
        let (mut out, mut piece) = (Vec::new(), Vec::new());
        dashed(&[[0.0, 0.0], [200.0, 0.0], [510.66, 0.0]], true, [22.5; 2], [0; 4], &mut out, &mut piece);
        assert_eq!(out.len(), 14, "{:?}", out.iter().map(|s| (s.a[0], s.b[0])).collect::<Vec<_>>());
        assert!((out[0].b[0] - 9.82).abs() < 0.01 && (out[1].a[0] - 29.46).abs() < 0.01 && (out[13].a[0] - 500.84).abs() < 0.01);
    }

    #[test]
    fn s4_8_width_runs_linearly_between_the_end_widths() {
        // 22.5 at the start, 28 at the end (4.8 end merge, linear along the item), at both edges of
        // every block: no step. A 400 m item has n 10; its middle block runs 190 to 210 m.
        let (mut out, mut piece) = (Vec::new(), Vec::new());
        dashed(&[[0.0, 0.0], [400.0, 0.0]], true, [22.5, 28.0], [0; 4], &mut out, &mut piece);
        assert_eq!(out.len(), 11);
        let w = |d: f32| 22.5 + 5.5 * d / 400.0;
        let near = |x: f32, y: f32| (x - y).abs() < 1e-3;
        assert!(near(out[0].half_width, 22.5) && near(out[0].half_end, w(10.0)), "{:?}", out[0]);
        assert!(near(out[5].half_width, w(190.0)) && near(out[5].half_end, w(210.0)), "{:?}", out[5]);
        assert!(near(out[10].half_width, w(390.0)) && near(out[10].half_end, 28.0), "{:?}", out[10]);
    }

    fn road_map(looks: Vec<RoadLook>) -> RoadMap {
        RoadMap { looks, ends: Vec::new(), full_detail: true, style: MapStyle { road: [112, 112, 112, 255], discovered: [255, 188, 32, 255], ..stock() }, lines_in: HashMap::new(), polys_in: HashMap::new() }
    }

    #[test]
    fn r1_only_secret_roads_are_dashed() {
        // gps-map-draw.md R1 worked example: road item flags 0x801000a carry bit 16, so it is secret.
        let secret = if 0x0801_000a_u32 >> 16 & 1 != 0 { mflag::ROAD_SECRET } else { 0 };
        assert!(road_dashes(true, secret));
        assert!(!road_dashes(true, 0));
        assert!(!road_dashes(true, mflag::UI_HIDDEN));
        // A map mode without full detail draws even a secret road solid.
        assert!(!road_dashes(false, secret));
        // A solid road of any length is one block, end to end.
        let mut out = Vec::new();
        let mut piece = Vec::new();
        dashed(&[[0.0, 0.0], [510.66, 0.0]], road_dashes(true, 0), [22.5; 2], [0; 4], &mut out, &mut piece);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].a, out[0].b), ([0.0, 0.0], [510.66, 0.0]));
    }

    #[test]
    fn p2_point_half_at_a_road_takes_the_road_rule() {
        let roads = road_map(vec![look(2, 0.0), look(4, 4.5)]);
        // Two road looks at the point's node: max lanes 4 and max s 4.5 -> 4 x 4.5 + 4.5.
        assert_eq!(roads.point_half(0xE00, [0, 1]), 22.5);
        // One one-lane look: max(4.5, 9) x 0.75.
        let one = road_map(vec![look(1, 0.0)]);
        assert_eq!(one.point_half(0xE00, [0, wts_nav::NO_MAP_LOOK]), 6.75);
        // No road: the size field of the visual flags, 9 x lane factor + class extra (size 0x300 -> 27, class 0x2000 -> +2).
        assert_eq!(roads.point_half(0x2300, [wts_nav::NO_MAP_LOOK; 2]), 29.0);
        assert_eq!(roads.point_half(0x2300, [wts_nav::NO_MAP_LOOK; 2]), mapshape::half_width(0x2300));
    }

    #[test]
    fn p4_polygon_color_by_kind_bit() {
        let roads = road_map(Vec::new());
        let s = roads.style;
        assert_eq!(roads.poly_color(0, false), Some(s.road));
        assert_eq!(roads.poly_color(0, true), Some(s.discovered));
        // A kind whose colour the file does not set is not drawn.
        let unset = RoadMap { style: MapStyle { area: [None; 3], ..s }, ..road_map(Vec::new()) };
        assert_eq!(unset.poly_color(1 << 17, false), None);
        assert_eq!(roads.poly_color(1 << 17, false), s.area[0]);
        assert_eq!(roads.poly_color(1 << 18, true), s.area_discovered[1]);
        assert_eq!(roads.poly_color(1 << 19, false), s.area[2]);
        // The lowest kind bit wins when several are set.
        assert_eq!(roads.poly_color(1 << 18 | 1 << 19, false), s.area[1]);
    }
}
