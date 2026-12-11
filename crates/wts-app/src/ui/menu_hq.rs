//! The map of HEADQUARTER SELECTION (`ui/hq_selection.sii`, portal 100000 with `ui/hq_selection_map.sii`).
//!
//! Spec `firstjob-complete.md` B 2.4: a pin for every city of the map; only a city with a garage unit is
//! clickable (large ringed pin), the others get a small dot. With no city chosen the screen picks one
//! clickable pin from the stock pin order (R36 (f)) with MT19937 seeded from the SHA-1 of the clock second
//! (R37), `index = (r * count) >> 32`. The tooltip shows the city name over the state name. Zoom is off; the
//! right mouse button moves the map ("Right button: Move map").
//!
//! The land, borders and coast are the stock picture `/material/ui/map/map.mat` laid over the rectangle
//! `ui_map_center` / `ui_map_size` of `def/map_data.sii` (R52). State names are `name_localized` at `pos`
//! of `def/country/*.sui`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use sha1::{Digest, Sha1};
use wts_formats::vfs::Vfs;
use wts_freight::mt::Mt;
use wts_render::overlay::{AtlasId, Overlay};

use super::screen::Fit;
use super::{Assets, Font};

/// The map widget in design units: left, right, top, bottom (y up).
const AREA: [f32; 4] = [17.0, 1423.0, 847.0, 77.0];
/// How far inside the widget a city must lie to be preselected (R36 step 1: 30 units a side).
const MARGIN: f32 = 30.0;
/// R52 HQ view transform in design units (y up), from the 1280 x 720 measurement
/// px_x = 0.010885 x + 1618.7, px_y = 0.010879 z + 316.3 through `Fit` (u 0.8, ox 64, oy 0):
/// 0.013606 and 0.013599 design units per metre (about 73.5 m per unit).
const DESIGN_PER_M_X: f64 = 0.013606;
const DESIGN_PER_M_Z: f64 = 0.013599;
const VIEW_X0: f64 = 1943.4;
const VIEW_Y0: f64 = 504.6;
const SCALE: f64 = 1.0 / DESIGN_PER_M_X;

/// World (x, z) to design units (y up) in the fixed HQ view, moved by `pan` metres (right mouse button).
pub fn world_to_design(x: f64, z: f64, pan: [f64; 2]) -> [f32; 2] {
    [((x - pan[0]) * DESIGN_PER_M_X + VIEW_X0) as f32, (VIEW_Y0 - (z - pan[1]) * DESIGN_PER_M_Z) as f32]
}
/// A click or hover reaches a pin this far away, design units.
const REACH: f32 = 13.0;
/// `def/map_data.sii` `ui_map_center` (game metres, NOT scaled, R52) and `ui_map_size` (km of real distance).
const MAP_CENTER: [f64; 2] = [-1550.0, -1250.0];
const MAP_SIZE_KM: f64 = 5240.0;
/// Game metres per km of real distance: `1000 / map scale 20.0` (R52).
const M_PER_KM: f64 = 50.0;
/// The pin colors: a pickable city, the chosen one (yellow, R52 (c)).
const CHOSEN: [u8; 4] = [255, 214, 0, 255];

/// The stock pin order of the candidates in the stock HQ view (R36 (f): 24 garage cities, Reno first,
/// Alamosa last), as city tokens.
pub const PIN_ORDER: [&str; 24] = [
    "reno", "fresno", "san_francisc", "albuquerque", "flagstaff", "san_diego", "los_angeles", "bakersfield", "vernal", "st_george", "moab", "salt_lake", "yuma", "montrose", "price", "phoenix",
    "carson_city", "farmington", "santa_fe", "steamboat_sp", "evanston", "sacramento", "las_vegas", "alamosa",
];

/// R37: the time seed. `time(NULL)` as 4 little-endian bytes -> SHA-1 -> the first 4 digest bytes read little-endian.
pub fn time_seed(unix_secs: u32) -> u32 {
    let d = Sha1::digest(unix_secs.to_le_bytes());
    u32::from_le_bytes([d[0], d[1], d[2], d[3]])
}

/// R36 step 3: the index of the default pin among `count` candidates, drawn in second `unix_secs`.
pub fn default_index(unix_secs: u32, count: usize) -> usize {
    let r = Mt::new(time_seed(unix_secs)).next();
    ((u64::from(r) * count as u64) >> 32) as usize
}

/// The default HQ city: the candidates are the stock pin order filtered to the cities the map has and the player can pick.
pub fn default_city<'a>(unix_secs: u32, candidates: &[&'a str]) -> Option<&'a str> {
    if candidates.is_empty() {
        return None;
    }
    Some(candidates[default_index(unix_secs, candidates.len())])
}

/// firstjob-complete B R40 `[code]` `[measured]`: Back / Esc on Headquarter Selection does nothing.
pub fn back_acts() -> bool {
    false
}

struct Pin {
    token: String,
    name: String,
    /// The state's token (`california`).
    state: String,
    x: f32,
    z: f32,
}

/// A state's name key and place on the map (game metres).
struct StateLabel {
    key: String,
    x: f64,
    z: f64,
}

/// What the loader thread found: every city of the map with its place, and the def data.
type Found = Option<Vec<(String, [f64; 3])>>;

/// Every float in a `(a, b, c)` text.
fn floats(s: &str) -> Vec<f64> {
    s.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == 'e' || c == '+')).filter_map(|t| t.parse().ok()).collect()
}

pub struct HqMap {
    found: Arc<Mutex<Found>>,
    names: Arc<Mutex<Vec<(String, String, String)>>>,
    states: Arc<Mutex<Vec<StateLabel>>>,
    pins: Vec<Pin>,
    clickable: HashSet<String>,
    center: [f64; 2],
    /// The chosen city's token.
    pub chosen: Option<String>,
    hover: Option<usize>,
    font: Option<usize>,
    /// The 2 x 2 tiles `map0..3` (column-major: 0 NW, 1 SW, 2 NE, 3 SE), the whole-extent picture `map` when they are missing.
    land: Vec<Option<AtlasId>>,
    loaded: bool,
}

/// R52: the world rectangle (low corner, high corner) of tile `map<i>`: index = 2 x column + row, column 0 west (x low),
/// row 0 north (z low), each a quarter split at the center (cx, cz) of a rectangle of half size `half`.
pub fn tile_rect(i: usize, cx: f64, cz: f64, half: f64) -> ([f64; 2], [f64; 2]) {
    let (col, row) = ((i / 2) as f64, (i % 2) as f64);
    let (x0, z0) = (cx - half + col * half, cz - half + row * half);
    ([x0, z0], [x0 + half, z0 + half])
}

fn pins_path(nav: &std::path::Path) -> PathBuf {
    nav.with_extension("usa.hqpins1")
}

fn cached_pins(nav: &std::path::Path) -> Option<Vec<(String, [f64; 3])>> {
    let text = std::fs::read_to_string(pins_path(nav)).ok()?;
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let name = parts.next()?.to_string();
        let mut p = [0.0; 3];
        for v in &mut p {
            *v = parts.next()?.parse().ok()?;
        }
        out.push((name, p));
    }
    (!out.is_empty()).then_some(out)
}

/// R35 (b) / B-90: a pin sits at the position of its city's visible item (file flag bit 0 clear), one per token.
/// The earlier pick, the largest area of a city, put Denver 2.6 km from the game's pin.
pub fn pick_visible(items: impl Iterator<Item = (String, u32, [f64; 3])>) -> Vec<(String, [f64; 3])> {
    let mut out: Vec<(String, [f64; 3])> = Vec::new();
    for (name, flags, pos) in items {
        if flags & 1 == 0 && !out.iter().any(|o| o.0 == name) {
            out.push((name, pos));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn read_pins(vfs: &Vfs, jobs: &wts_jobs::Jobs, nav: &std::path::Path) -> anyhow::Result<Vec<(String, [f64; 3])>> {
    use wts_formats::map::ItemData;
    let index = wts_world::map::MapIndex::open(vfs, "usa");
    let all: Vec<&wts_world::map::SectorName> = index.sectors.iter().collect();
    let loaded = wts_world::map::load(vfs, jobs, "usa", &all)?;
    let items = loaded.items.iter().filter_map(|item| match &item.data {
        ItemData::City(c) => loaded.node(c.node_uid).map(|n| (c.city.to_string(), item.header.flags, wts_formats::map::kdop::node_position(n))),
        _ => None,
    });
    let out = pick_visible(items);
    let text: String = out.iter().map(|c| format!("{}\t{}\t{}\t{}\n", c.0, c.1[0], c.1[1], c.1[2])).collect();
    let _ = std::fs::write(pins_path(nav), text);
    Ok(out)
}

impl HqMap {
    pub fn new(vfs: &Arc<Vfs>, game: PathBuf, assets: &mut Assets, o: &mut Overlay, r: &mut wts_render::Renderer, clickable: &[String]) -> HqMap {
        let found: Arc<Mutex<Found>> = Arc::new(Mutex::new(None));
        let names = Arc::new(Mutex::new(Vec::new()));
        let states = Arc::new(Mutex::new(Vec::new()));
        {
            let (vfs, found, names, states) = (vfs.clone(), found.clone(), names.clone(), states.clone());
            let _ = std::thread::Builder::new().name("ui-hq-map".into()).spawn(move || {
                let defs = wts_formats::defs::definitions(&vfs, "/def", "city");
                *names.lock().unwrap() = defs.iter().map(|(t, u)| (t.clone(), u.get("city_name").unwrap_or("").to_string(), u.get("country").unwrap_or("").to_string())).collect();
                // R52 (b): the state names at their `pos`.
                let (files, _) = vfs.list("/def/country");
                let mut labels = Vec::new();
                for f in files.iter().filter(|f| f.ends_with(".sui") || f.ends_with(".sii")) {
                    for u in wts_formats::defs::units(&vfs, &format!("/def/country/{f}")) {
                        if let (Some(key), Some(pos)) = (u.get("name_localized"), u.get("pos")) {
                            let p = floats(pos);
                            if p.len() >= 2 {
                                labels.push(StateLabel { key: key.trim().trim_matches('"').trim_matches('@').to_string(), x: p[0], z: p[p.len() - 1] });
                            }
                        }
                    }
                }
                *states.lock().unwrap() = labels;
                let Ok(nav) = wts_nav::cache::path_for(&game) else { return };
                let list = cached_pins(&nav).or_else(|| read_pins(&vfs, &wts_jobs::Jobs::new(4), &nav).ok());
                *found.lock().unwrap() = Some(list.unwrap_or_default());
            });
        }
        // R52: the whole-extent picture (borders and coast are part of it).
        let mut load = |name: &str, max: u32| vfs.texture(&format!("/material/ui/map/{name}.tobj"), max).ok().and_then(|t| super::menu_faces::decode(&t)).and_then(|(px, w, h)| o.add_atlas(r, &px, w, h).ok());
        // R52 layers: `map` over the whole rectangle, then the quarters `map0..3` above it (index 0 is `map`).
        let land: Vec<Option<AtlasId>> = std::iter::once("map".to_string()).chain((0..4).map(|i| format!("map{i}"))).map(|n| load(&n, 2048)).collect();
        HqMap { found, names, states, pins: Vec::new(), clickable: clickable.iter().filter(|c| super::garage_cities::GARAGE_CITIES.contains(&c.as_str())).cloned().collect(), center: [0.0, 0.0], chosen: None, hover: None, font: assets.load_font(vfs, o, r, "/font/normal.font"), land, loaded: false }
    }

    /// Forgets the choice, so the next tick preselects a city again.
    pub fn reset(&mut self) {
        self.chosen = None;
    }

    /// The tokens of the stock pin order that the map has and the player can pick (R36 (f) as data).
    fn candidates(&self) -> Vec<&'static str> {
        PIN_ORDER.iter().copied().filter(|t| self.clickable.contains(*t) && self.pins.iter().any(|p| p.token == *t)).collect()
    }

    fn to_design(&self, x: f32, z: f32) -> [f32; 2] {
        world_to_design(f64::from(x), f64::from(z), self.center)
    }

    fn inside(p: [f32; 2], margin: f32) -> bool {
        p[0] > AREA[0] + margin && p[0] < AREA[1] - margin && p[1] < AREA[2] - margin && p[1] > AREA[3] + margin
    }


    /// Takes the loader's result, moves the map by `drag` (design units) and finds the pin under `at`.
    /// Returns the token of a city that just got preselected.
    pub fn tick(&mut self, at: [f32; 2], drag: [f32; 2]) -> Option<String> {
        self.tick_at(at, drag, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32))
    }

    /// `tick` with the clock second given (R36 step 3 draws in the second of the first update that has pins).
    pub fn tick_at(&mut self, at: [f32; 2], drag: [f32; 2], unix_secs: u32) -> Option<String> {
        if !self.loaded
            && let Ok(mut f) = self.found.try_lock()
            && let Some(list) = f.take()
        {
            let names = self.names.lock().unwrap().clone();
            self.pins = list
                .into_iter()
                .map(|(token, p)| {
                    let (name, state) = names.iter().find(|n| n.0 == token).map(|n| (n.1.clone(), n.2.clone())).unwrap_or_default();
                    let name = if name.is_empty() { token.replace('_', " ") } else { name };
                    Pin { token, name, state, x: p[0] as f32, z: p[2] as f32 }
                })
                .collect();
            self.loaded = true;
        }
        self.center[0] -= f64::from(drag[0]) * SCALE;
        self.center[1] += f64::from(drag[1]) * SCALE;
        self.hover = None;
        let mut best = REACH;
        for (i, p) in self.pins.iter().enumerate() {
            if !self.clickable.contains(&p.token) {
                continue;
            }
            let d = self.to_design(p.x, p.z);
            let dist = ((d[0] - at[0]).powi(2) + (d[1] - at[1]).powi(2)).sqrt();
            if dist < best && Self::inside(d, 0.0) {
                (best, self.hover) = (dist, Some(i));
            }
        }
        if self.chosen.is_none() && self.loaded {
            let c = self.candidates();
            if let Some(token) = default_city(unix_secs, &c) {
                self.choose(token);
                return self.chosen.clone();
            }
        }
        None
    }

    /// A click on a design point: the token of the city it chose.
    pub fn click(&mut self, at: [f32; 2]) -> Option<String> {
        if !Self::inside(at, 0.0) {
            return None;
        }
        let i = self.hover?;
        let token = self.pins[i].token.clone();
        self.chosen = Some(token.clone());
        Some(token)
    }

    /// Chooses a city by token (arrow keys, scripts) and moves the view to it when it is out of sight.
    pub fn choose(&mut self, token: &str) {
        self.chosen = Some(token.to_string());
        if let Some(p) = self.pins.iter().find(|p| p.token == token)
            && !Self::inside(self.to_design(p.x, p.z), MARGIN)
        {
            let (mx, my) = ((AREA[0] + AREA[1]) * 0.5, (AREA[2] + AREA[3]) * 0.5);
            self.center = [f64::from(p.x) - (f64::from(mx) - VIEW_X0) * SCALE, f64::from(p.z) - (VIEW_Y0 - f64::from(my)) / DESIGN_PER_M_Z];
        }
    }

    /// The design point of a world position.
    fn to_design_f64(&self, x: f64, z: f64) -> [f32; 2] {
        self.to_design(x as f32, z as f32)
    }

    /// Draws the map, its pins and the tooltip. `state_name` turns a state token into its shown name.
    pub fn draw(&self, o: &mut Overlay, assets: &Assets, fit: Fit, hint: &str, state_name: &dyn Fn(&str) -> String) {
        let area = fit.rect(AREA);
        o.rect(area[0], area[1], area[2], area[3], [0, 0, 0, 255]);
        o.clip(Some(area));
        // R52: the picture over `ui_map_center` +- half `ui_map_size`.
        let half = MAP_SIZE_KM * 0.5 * M_PER_KM;
        let (cx, cz) = (MAP_CENTER[0], MAP_CENTER[1]);
        let white = [255, 255, 255, 255];
        let mut drew = false;
        if let Some(Some(base)) = self.land.first() {
            let nw = self.to_design_f64(cx - half, cz - half);
            let se = self.to_design_f64(cx + half, cz + half);
            let r = fit.rect([nw[0], se[0], nw[1], se[1]]);
            o.image(*base, r[0], r[1], r[2], r[3], [0.0, 0.0, 1.0, 1.0], white);
            drew = true;
        }
        for (i, l) in self.land.iter().skip(1).enumerate() {
            // Tile index = 2 x column + row: column 0 west (x low), row 0 north (z low).
            let ([x0, z0], [x1, z1]) = tile_rect(i, cx, cz, half);
            let (nw, se) = (self.to_design_f64(x0, z0), self.to_design_f64(x1, z1));
            let r = fit.rect([nw[0], se[0], nw[1], se[1]]);
            if let Some(a) = l {
                o.image(*a, r[0], r[1], r[2], r[3], [0.0, 0.0, 1.0, 1.0], white);
                drew = true;
            }
        }
        if !drew {
            o.rect(area[0], area[1], area[2], area[3], [38, 40, 44, 255]);
        }
        let font = self.font.map(|f| assets.font(f));
        if let Some(font) = font {
            let px = font.scale * fit.u * 1.05;
            for s in self.states.lock().unwrap().iter() {
                let d = self.to_design_f64(s.x, s.z);
                if Self::inside(d, 0.0) {
                    let text = state_name(&s.key);
                    let [x, y, _, _] = fit.rect([d[0], d[0], d[1], d[1]]);
                    // The label is centered on its `pos` (R52: "text centered at"), so the line starts half a line above it.
                    font.draw(o, x - font.width(px, &text) * 0.5, y - font.vert_span * px * 0.5, px, [190, 190, 190, 255], &text);
                }
            }
        }
        let chosen = self.chosen.as_ref().and_then(|c| self.pins.iter().position(|p| &p.token == c));
        for (i, p) in self.pins.iter().enumerate() {
            let d = self.to_design(p.x, p.z);
            if !Self::inside(d, 0.0) {
                continue;
            }
            let on = self.clickable.contains(&p.token);
            let s = if on { 14.0 } else { 6.0 };
            let r = fit.rect([d[0] - s * 0.5, d[0] + s * 0.5, d[1] + s * 0.5, d[1] - s * 0.5]);
            if !on {
                o.rect(r[0], r[1], r[2], r[3], [67, 67, 67, 128]);
            } else {
                // `city_pin_0`: grey ring, dark centre; the chosen pin is yellow (R52 (c)).
                o.rect(r[0], r[1], r[2], r[3], [148, 148, 148, 255]);
                let t = (3.0 * fit.u).max(1.0);
                let centre = if Some(i) == chosen { CHOSEN } else { [67, 67, 67, 255] };
                o.rect(r[0] + t, r[1] + t, r[2] - 2.0 * t, r[3] - 2.0 * t, centre);
            }
        }
        o.clip(None);
        let Some(font) = font else { return };
        let px = font.scale * fit.u * 1.05;
        if let Some(p) = self.hover.and_then(|i| self.pins.get(i)) {
            let d = self.to_design(p.x, p.z);
            tooltip(o, font, fit, px, d, &p.name, &state_name(&p.state));
        }
        font.draw(o, fit.rect([30.0, 300.0, 120.0, 90.0])[0], fit.rect([30.0, 300.0, 120.0, 90.0])[1], px, [200, 200, 200, 255], hint);
    }
}

fn tooltip(o: &mut Overlay, font: &Font, fit: Fit, px: f32, at: [f32; 2], line1: &str, line2: &str) {
    let line = font.vert_span * px;
    let w = font.width(px, line1).max(font.width(px, line2)) + 16.0 * fit.u;
    let h = line * 2.0 + 10.0 * fit.u;
    let [x, y, _, _] = fit.rect([at[0], at[0], at[1], at[1]]);
    let (bx, by) = (x - w * 0.5, y - 14.0 * fit.u - h);
    o.rect(bx, by, w, h, [24, 24, 26, 240]);
    let t = fit.u.max(1.0);
    o.rect(bx, by, w, t, [255, 168, 0, 255]);
    o.rect(bx, by + h - t, w, t, [255, 168, 0, 255]);
    o.rect(bx, by, t, h, [255, 168, 0, 255]);
    o.rect(bx + w - t, by, t, h, [255, 168, 0, 255]);
    font.draw(o, bx + 8.0 * fit.u, by + 5.0 * fit.u, px, [236, 236, 236, 255], line1);
    font.draw(o, bx + 8.0 * fit.u, by + 5.0 * fit.u + line, px, [170, 170, 170, 255], line2);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R36 / worked examples: the 8 measured careers, draw second -> default city, with the 24-candidate list.
    /// firstjob-complete B 2.4, B51, B52.
    #[test]
    fn default_city_reproduces_the_measured_careers() {
        for (secs, city) in [
            (1_796_765_008u32, "steamboat_sp"),
            (1_796_765_793, "fresno"),
            (1_796_766_553, "steamboat_sp"),
            (1_796_767_073, "moab"),
            (1_796_767_973, "albuquerque"),
            (1_796_769_580, "san_diego"),
            (1_796_773_554, "st_george"),
            (1_796_782_028, "evanston"),
        ] {
            assert_eq!(default_city(secs, &PIN_ORDER), Some(city), "second {secs}");
        }
    }

    /// firstjob-complete B R40.
    #[test]
    fn back_on_hq_does_nothing() {
        assert!(!back_acts());
    }

    /// firstjob-complete B 2.4, B89.
    #[test]
    fn the_pin_order_is_stock() {
        assert_eq!(PIN_ORDER.len(), 24);
        assert_eq!((PIN_ORDER[0], PIN_ORDER[23]), ("reno", "alamosa"));
        assert_eq!(PIN_ORDER[10], "moab");
        for t in PIN_ORDER {
            assert!(crate::ui::garage_cities::GARAGE_CITIES.contains(&t), "{t} has a garage");
        }
    }

    /// firstjob-complete B95, B52.
    #[test]
    fn the_draw_is_mt19937_over_sha1() {
        // R37 self-test: seed 5489 -> 3499211612.
        assert_eq!(Mt::new(5489).next(), 3_499_211_612);
        // Worked example 6: count 50, r = 0x80000000 -> 25.
        assert_eq!(((0x8000_0000u64 * 50) >> 32) as usize, 25);
        assert_eq!(default_city(1, &[]), None);
    }

    /// R52 worked examples at 1280 x 720 (Fit u 0.8, ox 64, oy 0): the five measured screen points, within 1 px.
    /// Reno and San Diego come from the pin rects (left, top in UI units) through the spec's own fit
    /// left = 0.013606 x + 1928.4, top = -0.013599 z + 487.4, which gives their world positions.
    /// firstjob-complete B 2.4.
    #[test]
    fn world_to_screen_matches_the_worked_examples() {
        let fit = Fit::new((1280.0, 720.0));
        let px = |x: f64, z: f64| {
            let d = world_to_design(x, z, [0.0, 0.0]);
            let r = fit.rect([d[0], d[0], d[1], d[1]]);
            [r[0], r[1]]
        };
        let world = |left: f64, top: f64| ((left - 1928.4) / 0.013606, (top - 487.4) / -0.013599);
        let (rx, rz) = world(530.7, 709.6);
        let (sx, sz) = world(581.7, 167.5);
        for (name, at, want) in [
            ("Nevada", px(-90_000.0, -14_000.0), [639.0, 164.0]),
            ("Arizona", px(-72_000.0, 22_000.0), [835.0, 556.0]),
            ("Utah", px(-67_000.0, -9_000.0), [889.0, 218.0]),
            ("Reno", px(rx, rz), [501.0, 139.0]),
            ("San Diego", px(sx, sz), [541.0, 572.0]),
        ] {
            let err = ((at[0] - want[0]).abs()).max((at[1] - want[1]).abs());
            println!("{name}: {at:?} want {want:?} err {err:.2}");
            assert!(err <= 1.0, "{name}: {at:?} vs {want:?}");
        }
    }

    /// R52: tile index = 2 x column + row (0 NW, 1 SW, 2 NE, 3 SE), split at the center `ui_map_center` (game metres, not scaled).
    /// firstjob-complete B94.
    #[test]
    fn tiles_are_the_quarters_split_at_the_center() {
        let (cx, cz, half) = (MAP_CENTER[0], MAP_CENTER[1], MAP_SIZE_KM * 0.5 * M_PER_KM);
        assert_eq!((cx - half, cz - half, cx + half, cz + half), (-132_550.0, -132_250.0, 129_450.0, 129_750.0));
        let (west, east) = (cx - half, cx);
        let (north, south) = (cz - half, cz);
        for (i, want) in [(0, [west, north]), (1, [west, south]), (2, [east, north]), (3, [east, south])] {
            let (lo, hi) = tile_rect(i, cx, cz, half);
            assert_eq!(lo, want, "tile {i}");
            assert_eq!([hi[0] - lo[0], hi[1] - lo[1]], [half, half]);
        }
        // Worked example: Reno (-101,652, -16,792) is west of the center and north of it (z below -1250): tile 0 (NW).
        let (lo, hi) = tile_rect(0, cx, cz, half);
        assert!(lo[0] <= -101_652.0 && -101_652.0 < hi[0] && lo[1] <= -16_792.0 && -16_792.0 < hi[1], "Reno");
    }

    /// B-90 / R35 (b): the pin of a city is its visible item (flag bit 0 clear), not the largest area.
    /// firstjob-complete B 2.4, B89.
    #[test]
    fn a_pin_takes_the_visible_item() {
        let items = vec![("denver".to_string(), 1, [1.0, 0.0, 1.0]), ("denver".to_string(), 0, [2.0, 0.0, 2.0]), ("denver".to_string(), 0, [3.0, 0.0, 3.0]), ("hidden".to_string(), 1, [4.0, 0.0, 4.0])];
        assert_eq!(pick_visible(items.into_iter()), vec![("denver".to_string(), [2.0, 0.0, 2.0])]);
    }

    #[test]
    fn floats_read_a_position_text() {
        assert_eq!(floats("(1.5, -2, 30)"), vec![1.5, -2.0, 30.0]);
    }
}

#[cfg(test)]
mod picture_probe {
    /// Reads the real install (set WTS_GAME): prints the format, size and alpha of the map textures.
    #[test]
    #[ignore]
    fn map_textures_decode() {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "C:/Program Files (x86)/Steam/steamapps/common/American Truck Simulator".into());
        let vfs = wts_formats::vfs::Vfs::open(std::path::Path::new(&game)).unwrap();
        for name in ["map", "map0", "map1", "map2", "map3"] {
            let t = vfs.texture(&format!("/material/ui/map/{name}.tobj"), 2048);
            match t {
                Ok(t) => {
                    let d = super::super::menu_faces::decode(&t);
                    let stat = d.as_ref().map(|(px, w, h)| {
                        let n = (*w * *h) as usize;
                        let a0 = px.chunks_exact(4).filter(|p| p[3] == 0).count();
                        let black = px.chunks_exact(4).filter(|p| p[0] < 8 && p[1] < 8 && p[2] < 8).count();
                        (*w, *h, n, a0, black)
                    });
                    if let (Some((px, w, h)), Ok(dir)) = (d.as_ref(), std::env::var("PROBE_OUT")) {
                        let mut rgb = format!("P6
{w} {h}
255
").into_bytes();
                        let mut al = format!("P6
{w} {h}
255
").into_bytes();
                        for p in px.chunks_exact(4) {
                            rgb.extend_from_slice(&p[..3]);
                            al.extend_from_slice(&[p[3], p[3], p[3]]);
                        }
                        std::fs::write(format!("{dir}/{name}_rgb.ppm"), rgb).unwrap();
                        std::fs::write(format!("{dir}/{name}_a.ppm"), al).unwrap();
                    }
                    eprintln!("{name}: {:?} {}x{} mips {} decoded {:?}", t.format, t.width, t.height, t.mips.len(), stat);
                }
                Err(e) => eprintln!("{name}: {e}"),
            }
        }
    }
}
