//! The GPS screen in the cab of the truck in `ots play` (docs/truck-model.md, "GPS screen").
//!
//! The interior's `computers.sui` names the screen's layout script (`gps_path`, `/ui/gps.sii`):
//! a 256 by 256 window with two groups. Group 100 holds a dark background (`white.mat` in
//! `ff191919`), a picture `bare_map.mat` over the whole window (the game's placeholder for its
//! live map: white with a blue rim and the player arrow in the middle; the script shows its
//! middle half, `left=0.25 right=0.75 bottom=0.25 top=0.75`), and a speed limit sign
//! (`look_template: txt.db_navi_spd`, in `/ui/template/text.sii`). Group 200 is one black
//! picture over everything. The truck model's screen material binds the placeholder
//! `/vehicle/truck/share/gps.tobj` (the word "GPS"), which the game paints over.
//!
//! Here group 100 is painted with `cpu_ui.rs` into the texture the screen material uses, as
//! `dash.rs` does for the dash computer. Where the script puts `bare_map.mat` we draw the road
//! map: the same strips as the route advisor's mini-map (`ui/map.rs`, colors from
//! `/def/map_data.sii`) seen by that map's level-1 camera (220 m up, tilted 40 degrees, `zoom_uplift[1]`
//! and `map_3d_camera_pitch`) on the 256 square, the truck in its middle and its direction up, and
//! the player arrow (`/material/ui/map/player.mat`) over it. Measured in stock captures of the
//! screen's render target (gps-map-draw.md G6): the game's own default for the screen is level 1,
//! the camera and the road widths (`road_size_factor[1]` without the advisor's extra 0.85) match.
//!
//! The job's route band, its green crossroad arrows and the amber of roads the truck has driven are drawn as the advisor's
//! minimap draws them (gps-map-draw.md section 10, RB1 to RB4: band half width S x 13.5 centred on the route path, colors
//! `navigation_current_color` and `navigation_arrow_color`, order fills, amber, band, arrows). Road shields are drawn at map mode 1 as 2 x `icon_size[1]` x 1.0 target pixels, the screen being a 256 x 256 layout window at one pixel per unit (GPS-CS1); open: RUN GPS-CAB-SHIELD-PX, one capture of the cab target to confirm the 20 px square..
//!
//! Not in the files, so ours: which state shows group 200 (we take it as the screen being off
//! and never draw it), the arrow's size in the screen (measured from the stock picture, not
//! read), and the `@@clr_black@@` color name of the sign's number (taken as black).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wts_cook::CookedTexture;
use wts_cook::blob::path_hash;
use wts_drive::TruckState;
use wts_formats::vfs::Vfs;
use wts_nav::{Graph, SECTOR_SIZE};
use wts_render::Renderer;
use wts_render::overlay::{LineView, MapSeg};

use super::cpu_ui::{self, Canvas, Ui};
use crate::ui::map::{MINI_FAR_PAST, MapQuad, MapStyle, MiniCamera, RoadMap, heading_up, item_segments, mini_camera, prefab_segments, route_half_width, sector_lines, sector_quads, shape_cells};

/// Layout size of the screen window, design units, and the texture's size.
const DESIGN: f32 = 256.0;
const SIZE: usize = 256;
/// Painting scale: canvas pixels per design unit (reduced to the texture afterwards).
const SUPER: f32 = 2.0;
/// Seconds between two uploads at most.
const EVERY: f64 = 0.25;
const LEVELS: usize = 4;
/// The map is painted again when the truck has moved this far (m) or turned this much (rad).
const MOVE: f64 = 1.5;
const TURN: f32 = 0.015;
/// The map level the cab screen shows (see [`cab_camera`]): the game's `stored_dashboard_map_mode` of a new profile
/// is 1 [data: save format default], and `/def/map_data.sii` calls `zoom_uplift[1]` the far zoom of the 3D map.
pub const CAB_LEVEL: usize = 1;
/// Height of the player arrow art in the 256 square screen, pixels [measured: the stock arrow triangle is 18 px wide,
/// 8 rows tall in the render target; the art draws that wide at this height].
const ARROW: f32 = 38.5;
/// Whether the job's route band, its crossroad arrows and the amber of driven roads are drawn on the screen: on since
/// gps-map-draw.md RB4 (stock cab target 256x256: band half width 13.0 +- 1 px against the rule's 13.5, colors exact in
/// linear space, order confirmed). Colors here are sRGB bytes of an sRGB texture, so the screen holds the stock target's
/// linear values (`ui::route_arrows::linear_byte`).
const ROUTE_BAND_MEASURED: bool = true;

/// The layout script the truck model found.
static FOUND: Mutex<Option<String>> = Mutex::new(None);

/// The texture key the screen material uses.
pub fn key() -> u64 {
    path_hash("/play/truck/gps-screen")
}

/// Whether the screen's map layer (roads, prefab shapes, player arrow) is drawn. On since gps-map-draw.md G6:
/// the level, tilt and width factor come from `/def/map_data.sii` (the route advisor's level-1 camera)
/// and were checked against stock captures of the screen's render target.
pub fn map_layer_on() -> bool {
    true
}

/// The camera of the cab screen's map on a widget `size` pixels wide and high: the route advisor's map camera at
/// level [`CAB_LEVEL`] (ui/map.rs `mini_camera`).
pub fn cab_camera(style: &MapStyle, size: [f32; 2]) -> MiniCamera {
    let mut cam = mini_camera(style, CAB_LEVEL, size);
    // The road width factor is `road_size_factor[level]` as it stands: the advisor's extra 0.85 is not applied here
    // [measured: stock stem 21.4 and 23.0 px wide against 18.2 and 20.1 px at 0.85, ratios 1.18 and 1.14].
    cam.road_scale = style.road_factor[CAB_LEVEL.min(7)];
    cam
}

/// The corners (walk order: a left, b left, b right, a right, left of a to b) in window pixels of the ground strip
/// `a`..`b` (ground pixels from the view's origin, before the tilt) whose half width is `ha` at `a` and `hb` at `b`
/// (ground pixels at the truck's depth), cut to the camera's near and far planes. `None` if nothing of it is in
/// front of the camera or a corner cannot be placed.
pub fn strip(view: &LineView, a: [f32; 2], b: [f32; 2], ha: f32, hb: f32, reach: f32) -> Option<[[f32; 2]; 4]> {
    let (p, q) = view.in_front(a, b)?;
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = (dx * dx + dy * dy).max(1e-12);
    let t = |r: [f32; 2]| ((r[0] - a[0]) * dx + (r[1] - a[1]) * dy) / len2;
    let (tp, tq) = (t(p), t(q));
    let (hp, hq) = (ha + (hb - ha) * tp, ha + (hb - ha) * tq);
    let (ux, uy) = (q[0] - p[0], q[1] - p[1]);
    let len = ux.hypot(uy).max(1e-6);
    let (ux, uy) = (ux / len, uy / len);
    let corner = |r: [f32; 2], along: f32, h: f32, side: f32| view.window([r[0] + ux * along * reach * h - uy * side * h, r[1] + uy * along * reach * h + ux * side * h]);
    Some([corner(p, -1.0, hp, 1.0)?, corner(q, 1.0, hq, 1.0)?, corner(q, 1.0, hq, -1.0)?, corner(p, -1.0, hp, -1.0)?])
}

pub fn enabled() -> bool {
    std::env::var("OTS_GPS").map_or(true, |v| v.trim() != "0")
}

/// The truck model's note of its interior's `gps_path`.
pub fn note(path: &str) {
    *FOUND.lock().unwrap() = Some(path.trim().trim_matches('"').to_string());
}

/// What the screen shows before its first picture is ready: the script's background color.
pub fn placeholder() -> CookedTexture {
    cpu_ui::texture(SIZE, SIZE, [0x19u8, 0x19, 0x19, 255].repeat(SIZE * SIZE), LEVELS)
}

enum Kind {
    /// The live map, where the script has `bare_map.mat`.
    Map,
    /// The speed limit sign: the template's markup with `%0` for the number.
    Limit(String),
    Markup(String),
}

struct Widget {
    kind: Kind,
    /// Left, bottom, right, top, design units, y up.
    rect: [f32; 4],
    layer: i32,
}

/// What paints the screen: owned by one paint job at a time.
struct Painter {
    ui: Ui,
    widgets: Vec<Widget>,
    style: MapStyle,
    canvas: Canvas,
    mask: Vec<f32>,
    /// The strips of the sectors round the truck, and which sectors those are (x0, x1, z0, z1).
    segs: Vec<MapSeg>,
    held: Option<[i32; 4]>,
    /// The prefab polygons of the same sectors (ui/map.rs, gps-map-draw.md P3).
    quads: Vec<MapQuad>,
    pts: Vec<[f32; 2]>,
    scratch: Vec<[f32; 2]>,
    /// The job's route from the truck on, copied by the frame thread before each paint.
    route: Vec<[f32; 2]>,
    /// The route elements the arrows are laid on and the element the truck is on, set with `route`.
    arrows: Option<(Arc<Vec<wts_freight::arrows::Element>>, usize)>,
    /// Map items the truck has driven (one bit each), their strips in the discovered color, and the lanes met since the
    /// last paint (gps-map-draw.md section 10, driven roads).
    seen: Vec<u64>,
    driven: Vec<MapSeg>,
    visits: Vec<u32>,
    dump: Option<String>,
    /// The shield atlas as a picture, made once from the shield loader's result.
    atlas: Option<cpu_ui::Pic>,
}

pub struct Gps {
    painter: Arc<Mutex<Painter>>,
    metric: bool,
    limit: u32,
    /// What the last picture showed: place, heading, limit, route segment.
    last: Option<([f64; 2], f32, u32, Option<usize>)>,
    sent_at: f64,
    looked_at: f64,
    /// Map items the truck has been on, and the lanes where each was first met, not yet handed to the painter.
    items: std::collections::HashSet<u32>,
    visited: Vec<u32>,
    painting: Option<wts_jobs::Handle<Arc<CookedTexture>>>,
    pending: Option<Arc<CookedTexture>>,
}

impl Gps {
    /// `None` when the truck named no GPS screen or its script did not load.
    pub fn new(vfs: &Vfs, metric: bool) -> Option<Gps> {
        let path = FOUND.lock().unwrap().clone()?;
        let script = crate::ui::Script::load(vfs, &path).ok()?;
        let mut templates = HashMap::new();
        // `text.sii` and the game's own additions to it (`text.ats.sii` holds the dashboard sign).
        for u in ["/ui/template/text.sii", "/ui/template/text.ats.sii"].into_iter().flat_map(|f| wts_formats::defs::units(vfs, f)) {
            if let Some(t) = u.get("text") {
                let name = u.name.strip_prefix(':').and_then(|r| r.split_once(" : ")).map_or(u.name.clone(), |(_, n)| n.trim().to_string());
                templates.insert(name, t.trim().trim_matches('"').to_string());
            }
        }
        // Group 200 is the black cover: its children are left out.
        let cover: Vec<&str> = script.elements.iter().filter(|e| e.kind == "ui::group" && e.id == 200).map(|e| e.name.as_str()).collect();
        let widgets: Vec<Widget> = script
            .elements
            .iter()
            .filter(|e| (e.kind == "ui::text_common" || e.kind == "ui::text") && !cover.contains(&e.parent.as_str()))
            .filter_map(|e| {
                let get = |k: &str| e.unit.get(k).map(|v| v.trim().trim_matches('"').to_string());
                let markup = get("text").unwrap_or_default();
                let kind = if markup.contains("bare_map.mat") {
                    Kind::Map
                } else if let Some(t) = get("look_template") {
                    Kind::Limit(templates.get(&t)?.replace("@@clr_black@@", "ff000000"))
                } else {
                    Kind::Markup(markup)
                };
                Some(Widget { kind, rect: [e.coords[0], e.coords[3], e.coords[1], e.coords[2]], layer: e.unit.get("layer").and_then(|v| v.trim().parse().ok()).unwrap_or(0) })
            })
            .collect();
        if !widgets.iter().any(|w| matches!(w.kind, Kind::Map)) {
            return None;
        }
        let side = (DESIGN * SUPER) as usize;
        let painter = Painter {
            ui: Ui::default(),
            widgets,
            style: MapStyle::load(vfs),
            canvas: Canvas::new(side, side),
            mask: vec![0.0; side * side],
            segs: Vec::new(),
            held: None,
            quads: Vec::new(),
            pts: Vec::new(),
            scratch: Vec::new(),
            route: Vec::new(),
            arrows: None,
            seen: Vec::new(),
            driven: Vec::new(),
            visits: Vec::new(),
            dump: std::env::var("OTS_DASH_DUMP").ok(),
            atlas: None,
        };
        Some(Gps { painter: Arc::new(Mutex::new(painter)), metric, limit: 0, last: None, sent_at: f64::NEG_INFINITY, looked_at: f64::NEG_INFINITY, items: Default::default(), visited: Vec::new(), painting: None, pending: None })
    }

    /// Called every frame, seated or not: keeps the limit of the last road under the truck.
    /// Junction curves carry no limit, so the last road's stays up, as on the route advisor;
    /// looking only while seated would miss the road the truck came from.
    pub fn road(&mut self, graph: &Graph, st: &TruckState, now: f64) {
        if now - self.looked_at < EVERY {
            return;
        }
        self.looked_at = now;
        if let Some(hit) = graph.nearest(st.position, 1.0).filter(|hit| hit.distance < 12.0) {
            let e = &graph.edges[hit.edge as usize];
            if self.items.insert(e.item) {
                self.visited.push(hit.edge);
            }
            let kph = f32::from(if e.truck_kph > 0 { e.truck_kph } else { e.speed_kph });
            if kph > 0.0 {
                self.limit = if self.metric { kph.round() as u32 } else { ((kph / 1.609_344 / 5.0).round() * 5.0) as u32 };
            }
        }
    }

    /// Called every frame from the play loop. When the picture changed, a job paints it and a
    /// later frame uploads it; the frame thread only compares, copies the route's points and
    /// hands the picture to the renderer.
    pub fn frame(&mut self, vfs: &Arc<Vfs>, jobs: &wts_jobs::Jobs, r: &mut Renderer, graph: &Arc<Graph>, st: &TruckState, now: f64) {
        if let Some(done) = self.painting.take_if(|p| p.is_done()) {
            self.pending = Some(done.join());
        }
        if let Some(t) = &self.pending {
            crate::part!("gps upload");
            if r.replace_texture(key(), t) {
                self.pending = None;
                self.sent_at = now;
            }
            return;
        }
        if self.painting.is_some() || now - self.sent_at < EVERY {
            return;
        }
        crate::part!("gps hand-over");
        let fwd = glam::Quat::from_array(st.orientation) * glam::Vec3::NEG_Z;
        let turn = heading_up(fwd.x, fwd.z);
        let mut route = None;
        crate::ui::route::with_line(&mut |_, seg, _| route = seg);
        let at = [st.position[0], st.position[2]];
        if let Some((p, t, l, s)) = self.last {
            let moved = (p[0] - at[0]).hypot(p[1] - at[1]) > MOVE;
            let turned = (t - turn).sin().abs() > TURN || (t - turn).cos() < 0.0;
            if !moved && !turned && l == self.limit && s == route && self.visited.is_empty() {
                return;
            }
        }
        self.last = Some((at, turn, self.limit, route));
        {
            // No paint job runs now, so the lock is free.
            let mut p = self.painter.lock().unwrap_or_else(|e| e.into_inner());
            p.route.clear();
            p.arrows = None;
            p.visits.append(&mut self.visited);
            crate::ui::route::with_line(&mut |pts, seg, _| {
                if let Some(seg) = seg.filter(|_| pts.len() >= 2) {
                    p.route.extend_from_slice(&pts[seg.min(pts.len() - 2)..]);
                }
            });
            crate::ui::route::with_shown(&mut |line, seg| {
                let at = seg.filter(|_| line.pts.len() >= 2).map(|s| s.min(line.pts.len() - 2));
                p.arrows = at.and_then(|s| line.elem.get(s).copied()).filter(|&e| e != u32::MAX).map(|e| (Arc::clone(&line.elements), e as usize));
            });
        }
        let (painter, vfs, graph, limit) = (self.painter.clone(), vfs.clone(), graph.clone(), self.limit);
        self.painting = Some(jobs.spawn_in(wts_jobs::Priority::Streaming, move || {
            wts_trace::zone!("gps paint");
            let mut p = painter.lock().unwrap_or_else(|e| e.into_inner());
            let started = std::time::Instant::now();
            let mut rgba = p.paint(&vfs, &graph, at, turn, limit);
            if let Some(dir) = &p.dump {
                println!("ots gps: painted in {:.2} ms, {} strips held, limit {}, {} widgets ({} limit signs)", started.elapsed().as_secs_f64() * 1e3, p.segs.len(), limit, p.widgets.len(), p.widgets.iter().filter(|w| matches!(w.kind, Kind::Limit(_))).count());
                super::dash::dump_png(dir, "gps.png", (SIZE, SIZE), &rgba);
            }
            super::dash::flip_rows(&mut rgba, SIZE);
            Arc::new(cpu_ui::texture(SIZE, SIZE, rgba, LEVELS))
        }));
    }
}

impl Painter {
    /// Keeps the map of the sectors within `reach` metres of `at`: the same road bands, prefab
    /// strokes and prefab polygons as the route advisor's mini-map (ui/map.rs).
    fn hold(&mut self, vfs: &Vfs, graph: &Graph, at: [f64; 2], reach: f64) {
        let cell = |v: f64| (v / SECTOR_SIZE).floor() as i32;
        let want = [cell(at[0] - reach), cell(at[0] + reach), cell(at[1] - reach), cell(at[1] + reach)];
        if self.held == Some(want) {
            return;
        }
        self.held = Some(want);
        self.segs.clear();
        self.quads.clear();
        let roads = RoadMap::shared(vfs, graph, &self.style);
        let inside = |(x, z): (i32, i32)| x >= want[0] && x <= want[1] && z >= want[2] && z <= want[3];
        for s in graph.sectors.iter().filter(|s| inside((s.x, s.z))) {
            for e in s.edge_start..s.edge_start + s.edge_count {
                item_segments(graph, &roads, e, self.style.road, &mut self.segs, &mut self.pts, &mut self.scratch);
            }
        }
        let mut cells: Vec<(i32, i32)> = shape_cells(&roads).filter(|c| inside(*c)).collect();
        cells.sort_unstable();
        cells.dedup();
        for c in cells {
            sector_lines(graph, &roads, c, self.style.road, &mut self.segs);
            sector_quads(graph, &roads, c, &mut self.quads);
        }
    }

    /// Adds the strips of the map items the truck has met since the last paint to the driven set (ui/driven.rs does the
    /// same for the advisor): a road item's lanes lie side by side in the edge list, a prefab is drawn from its map points.
    fn meet_lanes(&mut self, vfs: &Vfs, graph: &Graph) {
        if self.visits.is_empty() {
            return;
        }
        let roads = RoadMap::shared(vfs, graph, &self.style);
        for edge in std::mem::take(&mut self.visits) {
            let Some(e) = graph.edges.get(edge as usize) else { continue };
            let (word, bit) = ((e.item / 64) as usize, 1u64 << (e.item % 64));
            if self.seen.len() <= word {
                self.seen.resize(word + 1, 0);
            }
            if self.seen[word] & bit != 0 || self.driven.len() > MAX_DRIVEN {
                continue;
            }
            self.seen[word] |= bit;
            let same = |i: u32| graph.edges.get(i as usize).is_some_and(|x| x.item == e.item && x.sector == e.sector);
            let (mut lo, mut hi) = (edge, edge);
            while lo > 0 && same(lo - 1) {
                lo -= 1;
            }
            while same(hi + 1) {
                hi += 1;
            }
            for i in lo..=hi {
                item_segments(graph, &roads, i, self.style.discovered, &mut self.driven, &mut self.pts, &mut self.scratch);
            }
            if e.kind == wts_nav::kind::PREFAB {
                prefab_segments(graph, &roads, e.item, self.style.discovered, &mut self.driven);
            }
        }
    }

    fn paint(&mut self, vfs: &Vfs, graph: &Graph, at: [f64; 2], turn: f32, limit: u32) -> Vec<u8> {
        self.canvas.clear([0, 0, 0, 255]);
        let mut order: Vec<usize> = (0..self.widgets.len()).collect();
        order.sort_by_key(|&i| self.widgets[i].layer);
        for i in order {
            let r = self.widgets[i].rect;
            let rect = [r[0] * SUPER, (DESIGN - r[3]) * SUPER, (r[2] - r[0]) * SUPER, (r[3] - r[1]) * SUPER];
            match &self.widgets[i].kind {
                Kind::Map if map_layer_on() => self.map(vfs, graph, rect, at, turn),
                Kind::Map => {}
                Kind::Limit(tpl) if limit > 0 => {
                    let src = tpl.replace("%0", &limit.to_string());
                    self.ui.markup(vfs, &mut self.canvas, &src, rect, SUPER);
                }
                Kind::Limit(_) => {}
                Kind::Markup(src) => self.ui.markup(vfs, &mut self.canvas, src, rect, SUPER),
            }
        }
        self.canvas.reduce(SIZE, SIZE)
    }

    /// The road map in `rect` (canvas pixels: x, y, width, height): the route advisor's tilted map camera at the cab
    /// level ([`cab_camera`]), the truck in the middle of the rectangle and its direction up.
    fn map(&mut self, vfs: &Vfs, graph: &Graph, rect: [f32; 4], at: [f64; 2], turn: f32) {
        let cam = cab_camera(&self.style, [rect[2], rect[3]]);
        let reach = f64::from(if cam.tilted { cam.distance + MINI_FAR_PAST } else { rect[2].hypot(rect[3]) * 0.5 / cam.zoom }) + 60.0;
        self.hold(vfs, graph, at, reach);
        let view = LineView {
            clip: rect,
            origin: [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5],
            center: [at[0] as f32, at[1] as f32],
            turn,
            zoom: cam.zoom,
            width_scale: cam.road_scale,
            min_half_px: 0.0,
            grow_px: 0.0,
            over: [0; 4],
            tilt: cam.tilt,
            squeeze: cam.squeeze,
            far: cam.far,
            end_reach: 0.0,
        };
        let w = self.canvas.w;
        let w = self.canvas.w;
        self.meet_lanes(vfs, graph);
        let seen = |item: u32| self.seen.get((item / 64) as usize).is_some_and(|b| b >> (item % 64) & 1 != 0);
        // Prefab polygons under the roads, one mask per colour (gps-map-draw.md P4); driven ones take the discovered colors.
        let roads = RoadMap::shared(vfs, graph, &self.style);
        let mut colors: Vec<[u8; 4]> = self.quads.iter().filter_map(|q| roads.poly_color(q.visual, seen(q.item))).collect();
        colors.sort_unstable();
        colors.dedup();
        for c in colors {
            self.mask.fill(0.0);
            for q in self.quads.iter().filter(|q| roads.poly_color(q.visual, seen(q.item)) == Some(c)) {
                if let [Some(a), Some(b), Some(c), Some(d)] = q.pts.map(|p| view.window(view.ground(p))) {
                    fill(&mut self.mask, w, rect, [a, b, c, d]);
                }
            }
            self.canvas.mask(&self.mask, [c[0], c[1], c[2]]);
        }
        // The roads: each strip's own half width at both ends, times the level's scale S (ui/map.rs `mini`).
        self.mask.fill(0.0);
        let px = cam.road_scale * cam.zoom;
        for s in &self.segs {
            if let Some(q) = strip(&view, view.ground(s.a), view.ground(s.b), s.half_width * px, s.half_end * px, 0.0) {
                fill(&mut self.mask, w, rect, q);
            }
        }
        self.canvas.mask(&self.mask, [self.style.road[0], self.style.road[1], self.style.road[2]]);
        // Roads the truck has driven: the road fill in `road_discovered_color`, over the gray, under the band (RB3).
        if ROUTE_BAND_MEASURED && !self.driven.is_empty() {
            self.mask.fill(0.0);
            for s in &self.driven {
                if let Some(q) = strip(&view, view.ground(s.a), view.ground(s.b), s.half_width * px, s.half_end * px, 0.0) {
                    fill(&mut self.mask, w, rect, q);
                }
            }
            let c = self.style.discovered;
            self.canvas.mask(&self.mask, [c[0], c[1], c[2]]);
        }
        // The job's route from the truck on (gps-map-draw.md section 10): the band, then the green arrows over it.
        if ROUTE_BAND_MEASURED && self.route.len() >= 2 {
            let half = route_half_width(CAB_LEVEL) * px;
            self.mask.fill(0.0);
            route_band(&view, &self.route, half, &mut |q| fill(&mut self.mask, w, rect, q));
            let c = crate::ui::route::color();
            self.canvas.mask(&self.mask, [c[0], c[1], c[2]]);
            self.mask.fill(0.0);
            if crate::ui::route_arrows::ARROWS_READ {
                route_arrows(&view, self.arrows.as_ref(), half, &mut |q| fill(&mut self.mask, w, rect, q));
            }
            let c = crate::ui::route_arrows::COLOR;
            self.canvas.mask(&self.mask, [c[0], c[1], c[2]]);
        }
        self.shields(&view, rect);
        // The arrow and its halo lie on the ground, so the tilt flattens them (as on the advisor).
        if let Some(i) = self.ui.pic(vfs, "/material/ui/map/player.mat") {
            let pic = self.ui.pic_ref(i);
            let size = ARROW * SUPER;
            let (wd, h) = (size * pic.w as f32 / pic.h.max(1) as f32, size * cam.squeeze);
            self.canvas.pic(pic, [view.origin[0] - wd * 0.5, view.origin[1] - h * 0.5, wd, h], [0.0, 0.0, 1.0, 1.0], [255; 4]);
        }
    }
}

impl Painter {
    /// The road shields of the cab level in `rect` (canvas pixels), each a square of 2 x `icon_size[1]` target pixels
    /// (GPS-CS1; the canvas holds [`SUPER`] pixels per target pixel), in the order of `Set::each` (GPS-SO1).
    fn shields(&mut self, view: &LineView, rect: [f32; 4]) {
        use crate::ui::map_icons as icons;
        let Some(set) = crate::ui::shields::shared().and_then(|h| h.set()) else { return };
        let Some(bytes) = set.atlas() else { return };
        let alpha = icons::shield_alpha(icons::CAB_MODE);
        if alpha <= 0.0 {
            return;
        }
        let side = crate::ui::shields::Set::SIDE;
        let pic = self.atlas.get_or_insert_with(|| cpu_ui::Pic { w: side, h: side, px: bytes.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect() });
        let size = icons::icon_px(icons::CAB_MODE, icons::ItemKind::Overlay, icons::CAB_PX_PER_UNIT * SUPER)[0];
        let tint = [255, 255, 255, (alpha.min(1.0) * 255.0) as u8];
        let canvas = &mut self.canvas;
        set.each(view, rect, icons::CAB_MODE, |at, uv| canvas.pic(pic, [at[0] - size * 0.5, at[1] - size * 0.5, size, size], uv, tint));
    }
}

/// The most strips of driven roads the screen keeps.
const MAX_DRIVEN: usize = 60_000;

/// Calls `emit` with each ground strip of the route band, `half` ground pixels to each side of the route path (RB1).
fn route_band(view: &LineView, route: &[[f32; 2]], half: f32, emit: &mut dyn FnMut([[f32; 2]; 4])) {
    let Some(first) = route.first() else { return };
    let mut last = view.ground(*first);
    for p in &route[1..] {
        let q = view.ground(*p);
        // A band deeper than a pixel at the horizon is skipped, as on the advisor.
        if (q[0] - last[0]).hypot(q[1] - last[1]) >= 2.0 {
            if let Some(c) = strip(view, last, q, half, half, 0.5) {
                emit(c);
            }
            last = q;
        }
    }
}

/// Calls `emit` with the triangles of each crossroad arrow along the route (RB3, ui/route_arrows.rs), window pixels.
fn route_arrows(view: &LineView, arrows: Option<&(Arc<Vec<wts_freight::arrows::Element>>, usize)>, half: f32, emit: &mut dyn FnMut([[f32; 2]; 4])) {
    use crate::ui::route_arrows as ra;
    let Some((els, cur)) = arrows else { return };
    ra::lay(els, *cur, half / view.zoom, &mut |d| {
        if let Some(q) = ra::laid_dart(&|p| view.ground(p), d, half)
            && let [Some(a), Some(b), Some(n), Some(e)] = q.map(|p| view.window(p))
        {
            for t in ra::triangles([a, b, n, e]) {
                emit(t);
            }
        }
    });
}

/// Sets the mask to full cover on the pixels whose middle lies inside the four-cornered shape `p`
/// (corners in walk order), inside `rect`.
fn fill(mask: &mut [f32], w: usize, rect: [f32; 4], p: [[f32; 2]; 4]) {
    let h = (mask.len() / w.max(1)) as f32;
    let x0 = p.iter().map(|q| q[0]).fold(f32::INFINITY, f32::min).max(rect[0].max(0.0)).floor();
    let x1 = p.iter().map(|q| q[0]).fold(f32::NEG_INFINITY, f32::max).min((rect[0] + rect[2]).min(w as f32)).ceil();
    let y0 = p.iter().map(|q| q[1]).fold(f32::INFINITY, f32::min).max(rect[1].max(0.0)).floor();
    let y1 = p.iter().map(|q| q[1]).fold(f32::NEG_INFINITY, f32::max).min((rect[1] + rect[3]).min(h)).ceil();
    if !(x0 < x1 && y0 < y1) {
        return;
    }
    for y in y0 as usize..y1 as usize {
        let py = y as f32 + 0.5;
        for x in x0 as usize..x1 as usize {
            let px = x as f32 + 0.5;
            // Even-odd crossings of a ray to the right.
            let mut inside = false;
            for k in 0..4 {
                let (a, b) = (p[k], p[(k + 1) % 4]);
                if (a[1] > py) != (b[1] > py) && px < a[0] + (py - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
                    inside = !inside;
                }
            }
            if inside {
                mask[y * w + x] = 1.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fill;
    use super::{CAB_LEVEL, cab_camera, strip};
    use crate::ui::map::MapStyle;
    use wts_render::overlay::LineView;

    /// The stock `/def/map_data.sii` values of the camera and widths [data].
    fn stock() -> MapStyle {
        MapStyle { road: [112, 112, 112, 255], outline: [0; 4], navigation: [0; 4], discovered: [0; 4], uplift: [50.0, 220.0, 900.0, 4000.0, 1000.0, 5000.0, 18500.0, 45000.0], road_factor: [1.0, 1.0, 1.5, 3.0, 1.0, 1.5, 4.5, 8.0], pitch: 40.0, full_detail: [true; 8], area: [None; 3], area_discovered: [None; 3] }
    }

    fn view(cam: &crate::ui::map::MiniCamera) -> LineView {
        LineView { clip: [0.0, 0.0, 256.0, 256.0], origin: [128.0, 128.0], center: [0.0, 0.0], turn: 0.0, zoom: cam.zoom, width_scale: cam.road_scale, min_half_px: 0.0, grow_px: 0.0, over: [0; 4], tilt: cam.tilt, squeeze: cam.squeeze, far: cam.far, end_reach: 0.0 }
    }

    #[test]
    fn the_map_layer_is_on_at_the_level_the_stock_cab_shows() {
        assert!(super::map_layer_on());
        assert_eq!(CAB_LEVEL, 1);
    }

    #[test]
    fn the_cab_camera_is_the_advisors_level_one_on_the_square_screen() {
        // Level 1: 220 m up, tilted 40 degrees; the 256 square is narrower than 4:3, so
        // tan(half horizontal) = tan 40 and the focal length is 128 / tan 40 = 152.5 pixels.
        let cam = cab_camera(&stock(), [256.0, 256.0]);
        assert!(cam.tilted);
        assert_eq!(cam.distance, 220.0);
        assert!((cam.focal - 128.0 / 40f32.to_radians().tan()).abs() < 1e-3);
        // S = road_size_factor[1] = 1.0: the advisor's extra 0.85 is not in the cab screen (stock stem 14 to 18 % wider).
        assert_eq!(cam.road_scale, 1.0);
        // The horizon lies focal x tan 40 = 128 pixels above the truck: on the screen's top edge.
        assert!((cam.squeeze / cam.tilt - 128.0).abs() < 0.01);
    }

    #[test]
    fn a_road_narrows_with_distance_and_keeps_its_world_width_at_the_truck() {
        let cam = cab_camera(&stock(), [256.0, 256.0]);
        let v = view(&cam);
        // A strip along the heading, 11.25 m half width at the truck.
        let half = 11.25 * cam.zoom;
        let near = strip(&v, [0.0, 0.0], [0.0, -2.0], half, half, 0.0).unwrap();
        let far = strip(&v, [0.0, -100.0 * cam.zoom], [0.0, -102.0 * cam.zoom], half, half, 0.0).unwrap();
        let at_truck = (near[0][0] - near[3][0]).abs();
        assert!((at_truck - 2.0 * half).abs() < 0.5, "{at_truck} px across at the truck");
        // 100 m ahead the depth is 1 + 100 m x zoom x cos 40 / focal = 1.348, and a width shrinks by it.
        let ahead = (far[0][0] - far[3][0]).abs();
        assert!((ahead * 1.348 - at_truck).abs() < 0.02 * at_truck, "{ahead} px across 100 m ahead");
        assert!(far[0][1] < near[0][1], "and higher up the screen");
    }

    #[test]
    fn a_strip_behind_the_far_plane_is_not_placed() {
        let cam = cab_camera(&stock(), [256.0, 256.0]);
        let v = view(&cam);
        let m = 1400.0 * cam.zoom;
        assert!(strip(&v, [0.0, -m], [0.0, -m - 10.0], 3.0, 3.0, 0.0).is_none());
    }



    /// A route straight up the screen from 100 m behind the truck, longer than the arrows reach.
    fn straight() -> (LineView, Vec<[f32; 2]>, f32) {
        let cam = cab_camera(&stock(), [256.0, 256.0]);
        let route: Vec<[f32; 2]> = (0..=80).map(|i| [0.0, 100.0 - 20.0 * i as f32]).collect(); // 20 unit steps, as the route line has
        (view(&cam), route, 13.5 * cam.road_scale * cam.zoom)
    }

    /// The route as one path element between two nodes, the truck on it.
    fn elements(route: &[[f32; 2]]) -> (std::sync::Arc<Vec<wts_freight::arrows::Element>>, usize) {
        use wts_freight::arrows::{Element, Kind};
        let len: f32 = route.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
        let node = |dist| Element { kind: Kind::Node, dist, len: 0.0, lc: 0, short: false, pts: Vec::new() };
        let path = Element { kind: Kind::Path, dist: 0.0, len, lc: 0, short: false, pts: route.to_vec() };
        (std::sync::Arc::new(vec![node(0.0), path, node(len)]), 1)
    }

    fn mask_of(f: impl Fn(&mut dyn FnMut([[f32; 2]; 4]))) -> Vec<f32> {
        let mut m = vec![0.0f32; 256 * 256];
        f(&mut |q| fill(&mut m, 256, [0.0, 0.0, 256.0, 256.0], q));
        m
    }

    #[test]
    fn the_route_band_is_on_and_s_times_13_5_to_each_side_of_the_route() {
        assert!(super::ROUTE_BAND_MEASURED);
        let (v, route, half) = straight();
        let band = mask_of(|e| super::route_band(&v, &route, half, e));
        // At the truck's row the band is 2 x 13.5 x S map units wide, centred on the route (x = 128).
        let row = &band[128 * 256..129 * 256];
        let cover: f32 = row.iter().sum();
        let zoom = cab_camera(&stock(), [256.0, 256.0]).zoom;
        assert!((cover - 27.0 * zoom).abs() <= 1.5, "{cover} px, want {}", 27.0 * zoom);
        let (lo, hi) = (row.iter().position(|c| *c > 0.0).unwrap(), row.iter().rposition(|c| *c > 0.0).unwrap());
        assert!(((lo + hi + 1) as f32 * 0.5 - 128.0).abs() <= 0.5, "centred on the route");
    }

    #[test]
    fn the_arrows_lie_inside_the_band_and_over_it() {
        let (v, route, half) = straight();
        let band = mask_of(|e| super::route_band(&v, &route, half, e));
        let arrows = mask_of(|e| super::route_arrows(&v, Some(&elements(&route)), half, e));
        let n: f32 = arrows.iter().sum();
        assert!(n > 100.0, "arrows are drawn: {n} px");
        // Stock draws the arrow wider than the 0.7 half width inside a band of one half width: its pixels stay on the band
        // away from the route start (its first arrow overhangs it).
        let stray = (0..256).flat_map(|y| (0..256).map(move |x| (x, y))).filter(|(x, y)| arrows[y * 256 + x] > 0.0 && band[y * 256 + x] == 0.0 && (60..200).contains(y)).count();
        let rows: Vec<usize> = (0..256).filter(|y| (0..256).any(|x| arrows[y * 256 + x] > 0.0 && band[y * 256 + x] == 0.0)).collect();
        assert_eq!(stray, 0, "arrow pixels off the band, rows {rows:?}");
    }

    #[test]
    fn no_route_no_band_and_no_arrows() {
        let (v, _, half) = straight();
        assert_eq!(mask_of(|e| super::route_band(&v, &[], half, e)).iter().sum::<f32>(), 0.0);
        assert_eq!(mask_of(|e| super::route_arrows(&v, None, half, e)).iter().sum::<f32>(), 0.0);
    }
    #[test]
    fn a_polygon_fills_its_inside_only() {
        let mut mask = vec![0.0f32; 32 * 32];
        // A diamond around (16, 16): corners in walk order.
        fill(&mut mask, 32, [0.0, 0.0, 32.0, 32.0], [[16.0, 4.0], [28.0, 16.0], [16.0, 28.0], [4.0, 16.0]]);
        assert_eq!(mask[16 * 32 + 16], 1.0);
        assert_eq!(mask[5 * 32 + 5], 0.0, "outside the diamond, inside its box");
        assert_eq!(mask[16 * 32 + 26], 1.0);
    }

    #[test]
    fn a_rectangle_past_the_canvas_does_not_index_past_the_mask() {
        // A widget rectangle larger than the canvas, or starting left of it, indexed out of bounds.
        let mut mask = vec![0.0f32; 32 * 32];
        fill(&mut mask, 32, [-8.0, -8.0, 80.0, 80.0], [[-10.0, -10.0], [90.0, -10.0], [90.0, 90.0], [-10.0, 90.0]]);
        assert_eq!(mask[5 * 32 + 5], 1.0);
    }

    #[test]
    fn a_polygon_stays_inside_the_rectangle() {
        let mut mask = vec![0.0f32; 32 * 32];
        fill(&mut mask, 32, [0.0, 0.0, 16.0, 32.0], [[-10.0, 8.0], [40.0, 8.0], [40.0, 13.0], [-10.0, 13.0]]);
        assert_eq!(mask[10 * 32 + 5], 1.0);
        assert_eq!(mask[14 * 32 + 5], 0.0);
        assert_eq!(mask[10 * 32 + 20], 0.0, "outside the rectangle");
    }
}
