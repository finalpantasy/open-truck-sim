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
//! map: the same strips as the route advisor's mini-map (`ui/map.rs`, colors, zoom height and
//! road width factor from `/def/map_data.sii`), the job's route line (`ui/route.rs`) and the
//! player arrow (`/material/ui/map/player.mat`) in the middle, the truck's direction up.
//!
//! The map layer is OFF (`map_layer_on`): the stock screen's camera, width factor, route band and arrow
//! place are unmeasured (gps-map-draw.md G6), so only the background and the limit sign are drawn.
//!
//! Not in the files, so ours: which state shows group 200 (we take it as the screen being off
//! and never draw it), that the map is top-down with the truck in the middle (the game tilts
//! it), and the `@@clr_black@@` color name of the sign's number (taken as black).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wts_cook::CookedTexture;
use wts_cook::blob::path_hash;
use wts_drive::TruckState;
use wts_formats::vfs::Vfs;
use wts_nav::{Graph, SECTOR_SIZE};
use wts_render::Renderer;
use wts_render::overlay::MapSeg;

use super::cpu_ui::{self, Canvas, Ui};
use crate::ui::map::{MapQuad, MapStyle, RoadMap, heading_up, item_segments, sector_lines, sector_quads, shape_cells};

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
/// Height of the player arrow, design units (the route advisor's is 41 on a map about as large).
const ARROW: f32 = 41.0;
/// Half width of the route line, design units (as on the route advisor's map).
const ROUTE_HALF: f32 = 2.5;

/// The layout script the truck model found.
static FOUND: Mutex<Option<String>> = Mutex::new(None);

/// The texture key the screen material uses.
pub fn key() -> u64 {
    path_hash("/play/truck/gps-screen")
}

/// Whether the screen's map layer (roads, prefab shapes, route, player arrow) is drawn. Off: the stock screen's
/// camera (tilt, height), road width factor, route band width and arrow place are not measured (gps-map-draw.md G6),
/// and the owner's order is that an unread value is left undrawn. Turn on only with the measured values.
const MAP_MEASURED: bool = false;

pub fn map_layer_on() -> bool {
    MAP_MEASURED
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
    dump: Option<String>,
}

pub struct Gps {
    painter: Arc<Mutex<Painter>>,
    metric: bool,
    limit: u32,
    /// What the last picture showed: place, heading, limit, route segment.
    last: Option<([f64; 2], f32, u32, Option<usize>)>,
    sent_at: f64,
    looked_at: f64,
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
            dump: std::env::var("OTS_DASH_DUMP").ok(),
        };
        Some(Gps { painter: Arc::new(Mutex::new(painter)), metric, limit: 0, last: None, sent_at: f64::NEG_INFINITY, looked_at: f64::NEG_INFINITY, painting: None, pending: None })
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
            if !moved && !turned && l == self.limit && s == route {
                return;
            }
        }
        self.last = Some((at, turn, self.limit, route));
        {
            // No paint job runs now, so the lock is free.
            let mut p = self.painter.lock().unwrap_or_else(|e| e.into_inner());
            p.route.clear();
            crate::ui::route::with_line(&mut |pts, seg, _| {
                if let Some(seg) = seg.filter(|_| pts.len() >= 2) {
                    p.route.extend_from_slice(&pts[seg.min(pts.len() - 2)..]);
                }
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

    /// The road map in `rect` (canvas pixels: x, y, width, height), the truck in the middle
    /// and its direction up.
    fn map(&mut self, vfs: &Vfs, graph: &Graph, rect: [f32; 4], at: [f64; 2], turn: f32) {
        // As the route advisor's close zoom: the game's camera height, half of it across.
        let across = self.style.uplift[2] * 0.5;
        let zoom = rect[2] / across;
        let reach = f64::from(rect[2].hypot(rect[3]) * 0.5 / zoom) + 60.0;
        self.hold(vfs, graph, at, reach);
        let origin = [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5];
        let center = [at[0] as f32, at[1] as f32];
        let (cos, sin) = (turn.cos(), turn.sin());
        let to_px = |p: [f32; 2]| {
            let (dx, dy) = ((p[0] - center[0]) * zoom, (p[1] - center[1]) * zoom);
            [origin[0] + dx * cos - dy * sin, origin[1] + dx * sin + dy * cos]
        };
        let width_scale = self.style.road_factor[2];
        let w = self.canvas.w;
        // Prefab polygons under the roads, one mask per colour (gps-map-draw.md P4; nothing is driven here).
        let roads = RoadMap::shared(vfs, graph, &self.style);
        let mut colors: Vec<[u8; 4]> = self.quads.iter().filter_map(|q| roads.poly_color(q.visual, false)).collect();
        colors.sort_unstable();
        colors.dedup();
        for c in colors {
            self.mask.fill(0.0);
            for q in self.quads.iter().filter(|q| roads.poly_color(q.visual, false) == Some(c)) {
                fill(&mut self.mask, w, rect, q.pts.map(to_px));
            }
            self.canvas.mask(&self.mask, [c[0], c[1], c[2]]);
        }
        self.mask.fill(0.0);
        for s in &self.segs {
            line(&mut self.mask, w, rect, to_px(s.a), to_px(s.b), ((s.half_width + s.half_end) * 0.5 * width_scale * zoom).max(SUPER));
        }
        self.canvas.mask(&self.mask, [self.style.road[0], self.style.road[1], self.style.road[2]]);
        // The job's route from the truck on.
        if self.route.len() >= 2 {
            self.mask.fill(0.0);
            let mut a = to_px(self.route[0]);
            for p in &self.route[1..] {
                let b = to_px(*p);
                line(&mut self.mask, w, rect, a, b, ROUTE_HALF * SUPER);
                a = b;
            }
            let c = crate::ui::route::color();
            self.canvas.mask(&self.mask, [c[0], c[1], c[2]]);
        }
        if let Some(i) = self.ui.pic(vfs, "/material/ui/map/player.mat") {
            let pic = self.ui.pic_ref(i);
            let h = ARROW * SUPER;
            let wd = h * pic.w as f32 / pic.h.max(1) as f32;
            self.canvas.pic(pic, [origin[0] - wd * 0.5, origin[1] - h * 0.5, wd, h], [0.0, 0.0, 1.0, 1.0], [255; 4]);
        }
    }
}

/// Adds the coverage of a round-ended line `a`..`b`, `half` pixels to each side, to `mask`
/// (`w` pixels wide), inside `rect`. Where lines overlap the larger coverage stays.
fn line(mask: &mut [f32], w: usize, rect: [f32; 4], a: [f32; 2], b: [f32; 2], half: f32) {
    let pad = half + 1.0;
    // A widget may reach past the canvas (a screen laid out larger than the design size): the
    // mask is the canvas, so the rectangle is cut to it too.
    let h = (mask.len() / w.max(1)) as f32;
    let (left, top) = (rect[0].max(0.0), rect[1].max(0.0));
    let (right, bottom) = ((rect[0] + rect[2]).min(w as f32), (rect[1] + rect[3]).min(h));
    let x0 = (a[0].min(b[0]) - pad).max(left).floor();
    let x1 = (a[0].max(b[0]) + pad).min(right).ceil();
    let y0 = (a[1].min(b[1]) - pad).max(top).floor();
    let y1 = (a[1].max(b[1]) + pad).min(bottom).ceil();
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = (dx * dx + dy * dy).max(1e-9);
    for y in y0 as usize..y1 as usize {
        for x in x0 as usize..x1 as usize {
            let (px, py) = (x as f32 + 0.5 - a[0], y as f32 + 0.5 - a[1]);
            let t = ((px * dx + py * dy) / len2).clamp(0.0, 1.0);
            let d = (px - dx * t).hypot(py - dy * t);
            let cov = (half + 0.5 - d).clamp(0.0, 1.0);
            let m = &mut mask[y * w + x];
            if cov > *m {
                *m = cov;
            }
        }
    }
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
    use super::{fill, line};

    #[test]
    fn the_unmeasured_map_layer_stays_off() {
        // G6: no zoom, width factor or route band of the stock cab screen has been measured.
        assert!(!super::map_layer_on());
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
        line(&mut mask, 32, [-8.0, -8.0, 80.0, 80.0], [-10.0, -10.0], [90.0, 90.0], 2.0);
        assert_eq!(mask[5 * 32 + 5], 1.0);
    }

    #[test]
    fn a_line_covers_its_width_and_stays_inside_the_rectangle() {
        let mut mask = vec![0.0f32; 32 * 32];
        line(&mut mask, 32, [0.0, 0.0, 16.0, 32.0], [-10.0, 10.5], [40.0, 10.5], 2.0);
        assert_eq!(mask[10 * 32 + 5], 1.0);
        assert_eq!(mask[14 * 32 + 5], 0.0);
        assert_eq!(mask[10 * 32 + 20], 0.0, "outside the rectangle");
    }
}
