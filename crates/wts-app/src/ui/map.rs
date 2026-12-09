//! The road map: the GPS mini-map of the route advisor and the full-screen
//! world map.
//!
//! Roads come from the lane graph (`wts-nav`), turned once at start-up into
//! the overlay's line set: one strip per direction of a road item, as wide as
//! its lanes, and one strip per prefab lane curve. Straight runs are thinned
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
//! The mini-map is the game's tilted 3D map ([`MapData::mini`]); the world map is flat.
//! Roads the truck drives turn to the game's driven color (`driven.rs`).
//!
//! Differences from the game's map, for now: prefabs are drawn as their lane curves, wide
//! enough to close into one band, not as the filled shapes of their map points; roads the
//! game hides from its map are drawn; no background picture, road numbers or icons.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use wts_formats::vfs::Vfs;
use wts_nav::{Graph, SECTOR_SIZE, eflag, kind};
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
}

impl MapStyle {
    pub fn load(vfs: &Vfs) -> MapStyle {
        let mut s = MapStyle { road: [112, 112, 112, 255], outline: [0, 0, 0, 255], navigation: super::route::COLOR, discovered: [255, 188, 32, 255], uplift: [50.0, 220.0, 900.0, 4000.0, 1000.0, 5000.0, 18500.0, 45000.0], road_factor: [1.0, 1.0, 1.5, 3.0, 1.0, 1.5, 4.5, 8.0], pitch: 40.0 };
        for u in wts_formats::defs::units(vfs, "/def/map_data.sii") {
            let color = |k: &str| u.get(k).and_then(hex_color);
            // No profile, so no road has been driven: every road is in the color of a new game.
            s.road = color("road_color").unwrap_or(s.road);
            s.outline = color("outline_color").unwrap_or(s.outline);
            // hud-complete.md 4.7: the active route is drawn in `navigation_current_color` (code default FF0C42DF when
            // the file does not set it, as stock's does not), not in `navigation_color`.
            s.navigation = color("navigation_current_color").unwrap_or(s.navigation);
            s.discovered = color("road_discovered_color").unwrap_or(s.discovered);
            s.pitch = u.get("map_3d_camera_pitch").and_then(|v| v.trim().parse().ok()).filter(|p: &f32| (5.0..=85.0).contains(p)).unwrap_or(s.pitch);
            for (i, v) in u.all("zoom_uplift").enumerate().take(8) {
                s.uplift[i] = v.trim().parse().unwrap_or(s.uplift[i]);
            }
            for (i, v) in u.all("road_size_factor").enumerate().take(8) {
                s.road_factor[i] = v.trim().parse().unwrap_or(s.road_factor[i]);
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
    /// Filled by the loader thread; empty until it is done.
    pub cities: Arc<Mutex<Vec<City>>>,
}

/// Appends one strip: the polyline `pts` (metres, x east and z south),
/// moved `shift` metres to the right of its direction, thinned.
fn strip(pts: &[[f32; 2]], shift: f32, half_width: f32, color: [u8; 4], out: &mut Vec<MapSeg>, scratch: &mut Vec<[f32; 2]>) {
    if pts.len() < 2 {
        return;
    }
    scratch.clear();
    for i in 0..pts.len() {
        let (a, b) = (pts[i.saturating_sub(1)], pts[(i + 1).min(pts.len() - 1)]);
        let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
        let len = (dx * dx + dz * dz).sqrt().max(1e-6);
        // Right of the direction of travel on a map with z down.
        scratch.push([pts[i][0] - dz / len * shift, pts[i][1] + dx / len * shift]);
    }
    let mut anchor = 0;
    while anchor + 1 < scratch.len() {
        // The farthest point that keeps every point between within THIN of the chord.
        let mut end = anchor + 1;
        'grow: while end + 1 < scratch.len() {
            let (a, b) = (scratch[anchor], scratch[end + 1]);
            let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
            let len = (dx * dx + dz * dz).sqrt().max(1e-6);
            for p in &scratch[anchor + 1..=end] {
                if ((p[0] - a[0]) * dz - (p[1] - a[1]) * dx).abs() / len > THIN {
                    break 'grow;
                }
            }
            end += 1;
        }
        out.push(MapSeg { a: scratch[anchor], b: scratch[end], half_width, color });
        anchor = end;
    }
}

/// The line set for a lane graph, and where each sector's segments are in it.
pub fn build_segments(graph: &Graph, style: &MapStyle) -> (Vec<MapSeg>, Vec<SectorRange>) {
    let mut out: Vec<MapSeg> = Vec::with_capacity(graph.edges.len());
    let mut ranges = Vec::with_capacity(graph.sectors.len());
    let mut pts: Vec<[f32; 2]> = Vec::new();
    let mut scratch: Vec<[f32; 2]> = Vec::new();
    for (si, s) in graph.sectors.iter().enumerate() {
        let first = out.len() as u32;
        sector_segments(graph, si, style, &mut out, &mut pts, &mut scratch);
        ranges.push(SectorRange { x: s.x, z: s.z, first, count: out.len() as u32 - first });
    }
    (out, ranges)
}

/// Appends the strips of one sector of the lane graph (the cab's GPS screen draws from these too, gps.rs).
pub fn sector_segments(graph: &Graph, si: usize, style: &MapStyle, out: &mut Vec<MapSeg>, pts: &mut Vec<[f32; 2]>, scratch: &mut Vec<[f32; 2]>) {
    let s = &graph.sectors[si];
    for e in s.edge_start..s.edge_start + s.edge_count {
        edge_segments(graph, e, style.road, out, pts, scratch);
    }
}

/// Appends the strip of one lane of the graph in `color`, if the map shows that lane
/// (the roads a driven item is painted with come from here too, driven.rs).
pub fn edge_segments(graph: &Graph, e: u32, color: [u8; 4], out: &mut Vec<MapSeg>, pts: &mut Vec<[f32; 2]>, scratch: &mut Vec<[f32; 2]>) {
    let edge = &graph.edges[e as usize];
    if edge.kind > kind::PREFAB || edge.flags & eflag::NOT_ROAD_LANE != 0 || edge.flags & (eflag::MAIN | eflag::FROM_MAIN | eflag::TO_MAIN) == 0 {
        return;
    }
    let origin = graph.origin(edge.sector);
    pts.clear();
    pts.extend(graph.local_points(e).iter().map(|p| [(origin[0] + f64::from(p[0])) as f32, (origin[1] + f64::from(p[2])) as f32]));
    if edge.kind == kind::ROAD {
        // One strip per direction: the innermost lane's line, moved to the middle of its side.
        if edge.lane != 0 {
            return;
        }
        let look = graph.looks.get(usize::from(edge.def));
        let lanes = look.map_or(1, |l| if edge.flags & eflag::REVERSE != 0 { l.lanes_left } else { l.lanes_right }).max(1) as f32;
        let outward = if edge.flags & eflag::LEFT_HAND != 0 { -1.0 } else { 1.0 };
        strip(pts, outward * (lanes - 1.0) * LANE * 0.5, lanes * LANE * 0.5, color, out, scratch);
    } else {
        strip(pts, 0.0, LANE * 0.5, color, out, scratch);
    }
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
    let names: std::collections::HashMap<String, String> = wts_formats::defs::definitions(vfs, "/def", "city").into_iter().filter_map(|(token, u)| Some((token, u.get("city_name")?.to_string()))).collect();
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

/// Mini-map zoom steps (the F5 key goes round them).
pub const MINI_STEPS: usize = 3;
/// The step a new game shows: the middle one. On a stock 1920x1080 frame at Barstow (zoom never
/// touched) the roads fit an eye 135 m up, halfway between the two heights in `/def/map_data.sii`.
pub const MINI_START: usize = 1;
/// Focal length of the mini-map's eye, design units. Measured on the same stock frame: roads that
/// run along the truck's direction meet 163 pixels above the truck (the map's top edge), which is
/// `focal * tan(pitch)` at 1.2 pixels per unit and the file's 40 degrees.
const MINI_FOCAL: f32 = 162.0;
/// How much wider than its lanes (4.5 m each) the 3D map draws a road. The file gives 1 for these
/// zooms (`road_size_factor[0]`, `[1]`), but on the stock frame the two-lane road under the truck
/// is 22 m wide and the four-lane road across is 45 m: what the game adds to the lanes is not in its files.
const MINI_ROAD_WIDTH: f32 = 2.45;

impl MapData {
    /// The mini-map: roads around `pos` seen as the game's 3D map sees them, from behind and
    /// above the truck with its direction up the window, clipped to `rect`.
    /// `step` is the zoom step, `u` pixels per design unit.
    ///
    /// The eye: pitched `map_3d_camera_pitch` down, looking at the truck, as high as
    /// `zoom_uplift[0]` (close) to `[1]` (far), both from `/def/map_data.sii`. Its focal length
    /// is not in the game's files: [`MINI_FOCAL`] puts the horizon where a stock picture has it.
    #[allow(clippy::too_many_arguments)]
    pub fn mini(&self, o: &mut Overlay, rect: [f32; 4], pos: [f64; 3], forward: [f32; 2], step: usize, u: f32, arrow: Option<&Img>) {
        let t = step.min(MINI_STEPS - 1) as f32 / (MINI_STEPS - 1) as f32;
        let height = self.style.uplift[0] + (self.style.uplift[1] - self.style.uplift[0]) * t;
        let (sin, cos) = self.style.pitch.to_radians().sin_cos();
        let focal = MINI_FOCAL * u;
        // The truck is on the eye's axis, `height / sin` metres away.
        let zoom = focal * sin / height;
        // The truck sits in the middle of the map, as in stock.
        let origin = [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5];
        let view = LineView {
            clip: rect,
            origin,
            center: [pos[0] as f32, pos[2] as f32],
            turn: heading_up(forward[0], forward[1]),
            zoom,
            width_scale: MINI_ROAD_WIDTH,
            min_half_px: 0.75 * u,
            // Stock fills its roads in one flat color with no outline: lanes and junction curves side by side read as one band.
            grow_px: 0.0,
            over: [0; 4],
            tilt: cos / focal,
            squeeze: sin,
        };
        // Roads are drawn out to where the ground is a twelfth of its size at the truck: the last pixels under the horizon.
        let reach = f64::from(height / (sin * cos) * 11.0) + 60.0;
        for s in &self.sectors {
            let (x0, z0) = (f64::from(s.x) * SECTOR_SIZE, f64::from(s.z) * SECTOR_SIZE);
            let dx = (x0 - pos[0]).max(pos[0] - x0 - SECTOR_SIZE).max(0.0);
            let dz = (z0 - pos[2]).max(pos[2] - z0 - SECTOR_SIZE).max(0.0);
            if s.count > 0 && dx * dx + dz * dz < reach * reach {
                o.lines(s.first, s.count, &view);
            }
        }
        // Roads the truck has driven, over the gray (driven.rs).
        o.added_lines(0, o.added_line_count(), &view);
        // Stock colors the road band itself: the route covers the lane it follows, a little over so no gray shows beside it.
        super::route::draw(o, &view, (LANE * 0.5 * view.width_scale * view.zoom + u).max(2.5 * u), 2.5 * u); // freight hook (ui/route.rs): the job's route
        if let Some(img) = arrow {
            // The arrow and its halo lie on the ground, so the tilt flattens them.
            let size = 41.0 * u;
            turned(o, img, origin, [size * img.natural[0] / img.natural[1].max(1.0), size * sin], 0.0);
        }
    }
}

/// The full-screen map (M).
pub struct WorldMap {
    pub open: bool,
    /// World point in the middle of the window.
    center: [f64; 2],
    /// Metres per design unit.
    scale: f64,
    placed: bool,
}

impl WorldMap {
    pub fn new() -> WorldMap {
        WorldMap { open: false, center: [0.0, 0.0], scale: 40.0, placed: false }
    }

    /// Opens or closes it. Opening centers on the truck.
    pub fn toggle(&mut self, pos: [f64; 3]) {
        self.open = !self.open;
        if self.open {
            self.center = [pos[0], pos[2]];
            if !self.placed {
                self.scale = 12.0;
                self.placed = true;
            }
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
        if wheel != 0.0 {
            // The game's closest and whole-map heights bound the zoom.
            let (near, far) = (f64::from(style.uplift[4]) / 900.0, f64::from(style.uplift[7]) / 250.0);
            let new = (self.scale * 0.8f64.powf(f64::from(wheel))).clamp(near, far);
            let off = [f64::from(cursor[0] - window.0 * 0.5), f64::from(cursor[1] - window.1 * 0.5)];
            // The world point under the cursor stays under it.
            self.center[0] += off[0] * (self.scale - new) / f64::from(u);
            self.center[1] += off[1] * (self.scale - new) / f64::from(u);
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
