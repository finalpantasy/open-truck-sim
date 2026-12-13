//! The route advisor of `ots play`, drawn from the game's own layout scripts:
//! the GPS panel at the bottom right (`/ui/adviser_gps.sii`) and the
//! tachometer with its lamp bar at the bottom left
//! (`/ui/adviser_tachometer.sii`), plus the world map on M.
//!
//! The scripts give every rectangle, text style, icon and needle. What they
//! do not give is which simulation value goes into which unit and when a
//! unit is shown: that is in the game's code. The table in [`Adviser::draw`]
//! binds unit ids to our truck by hand; `docs/ui.md` lists the ids.
//!
//! Units with nothing behind them yet are left out instead of showing made-up
//! values: fatigue and rest time, time to destination, cruise control, turn
//! signals, beams, and every lamp but the parking brake. Fuel shows a full
//! bar (no fuel simulation yet).

use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use wts_drive::TruckState;
use wts_formats::vfs::Vfs;
use wts_nav::Graph;
use wts_render::Renderer;
use wts_render::overlay::{Overlay, TextBuf};

use super::adviser_parity::{self, AdvisorClock, DialTickSpec};
use super::map::{MINI_START, MINI_STEPS, MapData, RoadMap, MapStyle, WorldMap};
use super::{Assets, DESIGN_HEIGHT, DESIGN_WIDTH, Img, Markup, Script, script_number};

/// What the window's keys and mouse asked for since the last frame.
#[derive(Clone, Copy, Default)]
pub struct UiInput {
    pub map_toggle: bool,
    pub zoom_cycle: bool,
    /// Wheel steps, positive zooms in.
    pub wheel: f32,
    /// Mouse movement with the left button down, pixels.
    pub drag: [f32; 2],
    pub cursor: [f32; 2],
}

#[derive(Clone, Copy, PartialEq)]
enum Widget {
    Gps,
    Tachometer,
    Lamps,
}

enum Kind {
    /// A rounded panel in the color of the unit's value.
    Panel([u8; 4]),
    /// Markup with the unit's own `|`-separated value as arguments.
    Text(Markup, Vec<String>),
    Map,
    /// An indicator of the tachometer's bottom row: the button template's normal and lit looks.
    Lamp(Markup, Markup),
    Needle { img: Img, angles: [f32; 2], values: [f32; 2], reference: [f32; 2] },
}

struct Item {
    widget: Widget,
    id: i32,
    layer: i32,
    coords: [f32; 4],
    /// Freight hook: where the unit sits while a job's route is up (the script's own place; `coords` is the place without the destination row).
    routed: [f32; 4],
    /// Job card (ui/route.rs `JobCard`): where the unit sits with the job card up (the script's own place), and whether it is part of the card.
    jobbed: [f32; 4],
    job: bool,
    /// Part of the zoom row (group 1400), which moves with the map's bottom (hud-complete.md 4.6).
    zoom: bool,
    kind: Kind,
}

pub struct Adviser {
    assets: Assets,
    items: Vec<Item>,
    map: MapData,
    world: WorldMap,
    arrow: Option<Img>,
    tick: Option<Img>,
    tick_spec: DialTickSpec,
    dial_color: [u8; 4],
    font_normal: Option<usize>,
    font_small: Option<usize>,
    /// Where the dial's numbers sit: offset of the template number from the needle's pivot, design units.
    dial_label: [f32; 2],
    metric: bool,
    /// Euro Truck Simulator 2: euro money and the 24-hour clock (the game and its locale, not the unit option).
    ets2: bool,
    /// The dial ends at this engine speed.
    rpm_scale: f32,
    zoom_step: usize,
    /// The world clock's hour (`daynight.rs`); none while the light stands at the fixed frame's hour.
    hours: Option<f32>,
    clock: AdvisorClock,
    /// The truck's lights are on (the low beam lamp).
    lights: bool,
    /// `OTS_HUD=all`: the parking brake lamp is drawn whatever the brake does (pictures).
    pub lamp_test: bool,
    /// The speed limit sign (hud-complete.md 4.2), and seconds since the road under the truck was looked up (zone, driven roads).
    limit: crate::hud_stock::LimitSign,
    limit_age: f64,
    /// hud-complete.md 6.1: the finances row's change display; 6.2: the player's damage cache that sends event 12.
    finances: crate::hud_stock::Finances,
    damage_cache: [crate::hud_stock::DamageCache; 3],
    /// hud-complete.md 4.6: the map's bottom edge in the UI file (the strip shown, one line), design units.
    map_b_data: f32,
    /// Country id to the zone abbreviation of the state's `time_zone_name`, and the country the truck is in.
    zones: HashMap<u8, String>,
    country: u8,
    vfs: Arc<Vfs>,
    /// The job card's cargo icon: the cargo token it was made for, and the picture.
    job_icon: Option<(String, Markup)>,
    /// The job card's texts, made when the card changes, not every frame (no heap allocation inside a frame).
    card: CardText,
    /// City token -> "San Diego (CA)" for the card's destination line (`city_places`).
    places: std::collections::HashMap<String, String>,
    /// The time to the mandatory break (ui/status.rs).
    rest: super::status::Rest,
    /// Roads the truck has driven (ui/driven.rs).
    driven: super::driven::Driven,
    /// Length of the fatigue bar (unit 1103) and the right end of the damage row's last bar (5034), design units.
    rest_bar: f32,
    /// The damage row: left of the percent text (5012), the gap to its bar, and where the truck's bar ends, design units.
    damage_row: [f32; 3],
    /// HUD lane (hud_stock.rs): the three damage bars (truck, trailer, cargo) with their hit animation, the dial's
    /// tick step and label divisor, and `clr_sel` for the bars' amber layer.
    bars: [crate::hud_stock::DamageBar; 3],
    dial_step: [f32; 2],
    sel: [u8; 4],
}

/// The job card's texts for one setting of the card (`route::job_generation`).
#[derive(Default)]
struct CardText {
    generation: u64,
    on: bool,
    name: String,
    mass: String,
    pay: String,
    dest: String,
}

impl CardText {
    fn of(generation: u64, card: Option<&super::route::JobCard>, metric: bool, places: &std::collections::HashMap<String, String>) -> CardText {
        let Some(c) = card else { return CardText { generation, ..CardText::default() } };
        let mut pay = String::new();
        // The euro sign as a Rust escape: "{20ac}" without the `\u` prints those six characters.
        super::status::amount(&mut pay, c.pay.round() as i64, if metric { "\u{20ac}" } else { "$" });
        CardText { generation, on: true, name: if c.name.is_empty() { super::route::cargo_name(&c.cargo) } else { c.name.clone() }, mass: { let mut m = String::new(); crate::hud_stock::write_mass(&mut m, c.mass_kg, crate::hud_stock::feed::weight_mode(metric)); m }, pay, dest: dest_line(places, &c.city, &c.company) }
    }
}

/// The hour of the fixed light `ots play` shows without `--time` (`daynight.rs` starts its clock there).
const FIXED_HOUR: f32 = 13.0;

/// Units that have no source in our simulation yet, or that the game shows
/// only in states we do not have.
const HIDDEN: [i32; 5] = [1770, 2311, 2312, 2313, 2110];

/// The damage row's units for the trailer and the cargo (icon, percent, bar). Stock shows them
/// with a trailer coupled; without one the truck's bar runs to the row's right edge.
const TRAILER_DAMAGE: std::ops::RangeInclusive<i32> = 5021..=5025;
const CARGO_DAMAGE: std::ops::RangeInclusive<i32> = 5031..=5035;

impl Adviser {
    pub fn new(vfs: &Arc<Vfs>, game: &Path, o: &mut Overlay, r: &mut Renderer, graph: &Graph, rpm_limit: f32, metric: bool) -> Result<Adviser> {
        let mut assets = Assets::new(vfs)?;
        let mut items = Vec::new();
        let mut dial_label = [-54.5, 22.0];
        let mut tick_spec = DialTickSpec::default();
        let (mut rest_bar, mut damage_row) = (43.0, [1170.0, 4.0, 1410.0]);
        let mut map_b_data = 42.0;
        // The indicator looks: `n_pml` is the lamp off, `p_pml` the lamp lit.
        let buttons: HashMap<String, (String, String)> = wts_formats::defs::units(vfs, "/ui/template/button.sii")
            .into_iter()
            .filter_map(|u| Some((super::header(&u).1, (u.get("n_pml")?.to_string(), u.get("p_pml")?.to_string()))))
            .filter(|(name, _)| name.starts_with("btn.adv_"))
            .collect();
        let roots: [(&str, Widget, &[&str]); 2] = [("/ui/adviser_gps.sii", Widget::Gps, &["_nameless._.adviser.widget", "_nameless._.finances", "_nameless._.damage", "_nameless._.job.info"]), ("/ui/adviser_tachometer.sii", Widget::Tachometer, &["_nameless._.tachometer.widget", "_nameless._.indicator.widget"])];
        for (path, widget, groups) in roots {
            let script = Script::load(vfs, path)?;
            let electric = script.by_id(2200).map(|e| e.name.clone());
            // The script is laid out with the time-to-destination row (1200) under the map. Without a
            // route stock hides the row and the map reaches the panel's bottom, with the margin it has
            // at the sides; the zoom key (group 1400) sits in the map's corner and moves down with it.
            let grow = match (script.by_id(1001), script.by_id(1700)) {
                (Some(panel), Some(map)) if widget == Widget::Gps => (map.coords[3] - panel.coords[3] - (map.coords[0] - panel.coords[0])).max(0.0),
                _ => 0.0,
            };
            let zoom_group = script.by_id(1400).map(|e| e.name.clone());
            // The job card (group 7000) and the bus job's alternate card under it, which is not drawn (freight jobs only).
            let (job_group, bus_group) = (script.by_id(7000).map(|e| e.name.clone()), script.by_id(7003).map(|e| e.name.clone()));
            // The money and damage rows: the script stacks them over the job box (group 7000), which is not
            // drawn here, so they come down onto the panel with the gap the script leaves between rows, as in stock.
            let rows_drop = match (script.by_id(1000), script.by_id(4000), script.by_id(5000)) {
                (Some(panel), Some(money), Some(damage)) => (damage.coords[3] - (money.coords[3] - damage.coords[2]) - panel.coords[2]).max(0.0),
                _ => 0.0,
            };
            let pivot = script.by_id(2101).map(|e| [(e.coords[0] + e.coords[1]) * 0.5, (e.coords[2] + e.coords[3]) * 0.5]);
            if let (Some(p), Some(label)) = (pivot, script.by_id(2180)) {
                dial_label = [(label.coords[0] + label.coords[1]) * 0.5 - p[0], p[1] - (label.coords[2] + label.coords[3]) * 0.5];
            }
            if widget == Widget::Tachometer {
                tick_spec = DialTickSpec::from_script(&script);
            } else {
                rest_bar = script.by_id(1103).map_or(rest_bar, |e| e.coords[1] - e.coords[0]);
                if let (Some(text), Some(bar), Some(pad), Some(last)) = (script.by_id(5012), script.by_id(5013), script.by_id(5015), script.by_id(5034)) {
                    damage_row = [text.coords[0], bar.coords[0] - text.coords[1], last.coords[1] - (pad.coords[1] - pad.coords[0])];
                }
            }
            for e in &script.elements {
                let Some(group) = groups.iter().position(|g| script.under(e, g)) else { continue };
                if HIDDEN.contains(&e.id) || electric.as_deref().is_some_and(|g| script.under(e, g)) || e.id == 2180 {
                    continue;
                }
                if bus_group.as_deref().is_some_and(|g| script.under(e, g)) {
                    continue;
                }
                let job = widget == Widget::Gps && job_group.as_deref().is_some_and(|g| script.under(e, g));
                let widget = if widget == Widget::Tachometer && group == 1 { Widget::Lamps } else { widget };
                let layer = e.unit.get("layer").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                let value: Vec<String> = e.unit.get("value").unwrap_or("").split('|').map(str::to_string).collect();
                let kind = match e.kind.as_str() {
                    "ui::text_common" => {
                        let template = e.unit.get("look_template").unwrap_or("");
                        if e.id == 1200 {
                            // Freight hook: the destination row. Its value is the row's own markup (the icon, then a sample time); the text after the last tag is ours.
                            let own = value[0].rfind('>').map_or(String::new(), |i| value[0][..=i].to_string());
                            let Some(text) = assets.template(template).map(|t| t.replace("%0", &format!("{own}%0"))) else { continue };
                            Kind::Text(assets.compile(vfs, o, r, &text), Vec::new())
                        } else if template == "txt.window.bcg_rect4" {
                            // hud-complete.md 2: a panel takes the colour of its file; backgrounds (base+1) get `g_adviser_alpha` when drawn.
                            let rgba = assets.color(&value[0]).unwrap_or([30, 30, 30, 255]);
                            Kind::Panel(rgba)
                        } else if template == "txt.adviser.damagebar" {
                            // The bar's first layer is its gray base; the two after it are the fills, as wide as the damage (none yet: nothing wears).
                            let Some(base) = assets.template(template).and_then(|t| t.split("<ret>").next()).map(str::to_string) else { continue };
                            Kind::Text(assets.compile(vfs, o, r, &base), Vec::new())
                        } else if let Some(text) = assets.template(template).filter(|t| t.contains("src=%0")).map(|t| t.replace("%0", value[0].trim())) {
                            // A template whose picture is the unit's value (the damage row's icons).
                            Kind::Text(assets.compile(vfs, o, r, &text), Vec::new())
                        } else if let Some(text) = assets.template(template).map(str::to_string) {
                            // A template written over several lines (the money row's) can come with its opening quote: text
                            // before the first tag would start the line before the alignment is set.
                            let text = text.trim_start_matches(|c: char| c == '"' || c.is_whitespace());
                            // The game file breaks the string over two lines and our parser keeps the first: the right-hand string (%1, one pixel lower) is the second.
                            let fixed;
                            let text = if template == "txt.adviser.finances" {
                                // HUD lane: the profit icon before "/ 7d" (localization `adv_last_7_days`: "displayed using a profit
                                // icon"); 16 x 16 in `clr_txt` like the row's bank icon (its markup is an open RE question).
                                const PROFIT: &str = "<img src=/material/ui/adviser/profit.mat color=@@clr_txt@@ width=16 height=16>%1";
                                let t = if text.contains("%1") { text.replace("%1", PROFIT) } else { format!("{text}<offset vshift=1><align hstyle=right vstyle=center>{PROFIT}</align>") };
                                // hud-complete.md 6.1: the balance part's colour is %2 (clr_txt, or clr_green / clr_red during the change display).
                                fixed = t.replace("@@clr_txt@@>%0", "%2>%0");
                                fixed.as_str()
                                        } else if e.id == 7031 {
                                // HUD lane (hud-driving.md 2.3): the job's time line is white or red; the colour goes in as %1.
                                fixed = text.replace("@@clr_txt@@", "%1");
                                fixed.as_str()
                            } else {
                                text
                            };
                            if std::env::var("OTS_UI_DEBUG").is_ok_and(|v| v == "1") && e.id == 4020 {
                                println!("ots ui: money row template {template:?} {text:?}");
                            }
                            Kind::Text(assets.compile(vfs, o, r, text), value)
                        } else {
                            continue;
                        }
                    }
                    "ui::text" => match e.unit.get("text") {
                        // The pump icon beside the fuel bar: the script holds its low-fuel look (red); with fuel in the tank stock shows it in the text color.
                        // HUD lane (hud-driving.md 2.8): always shown, `clr_white`, `clr_red` with the warning: the colour is %0.
                        Some(text) if e.id == 2406 => Kind::Text(assets.compile(vfs, o, r, &text.replace("@@clr_red@@", "%0")), Vec::new()),
                        Some(text) if !text.is_empty() => Kind::Text(assets.compile(vfs, o, r, &text.to_string()), Vec::new()),
                        _ => continue,
                    },
                    "ui::button_common" => match buttons.get(e.unit.get("look_template").unwrap_or("")) {
                        Some((off, on)) => Kind::Lamp(assets.compile(vfs, o, r, off), assets.compile(vfs, o, r, on)),
                        None => continue,
                    },
                    "ui_map" => Kind::Map,
                    "ui_gauge" => {
                        let n = |k: &str| e.unit.get(k).and_then(script_number).unwrap_or(0.0);
                        let Some(img) = e.unit.get("material").and_then(|m| assets.mat(vfs, o, r, m)) else { continue };
                        Kind::Needle { img, angles: [n("min"), n("max")], values: [n("value_min"), n("value_max")], reference: [n("xref_pos"), n("yref_pos")] }
                    }
                    _ => continue,
                };
                let mut coords = e.coords;
                let mut routed = e.coords;
                if widget == Widget::Gps && group > 0 {
                    for c in [&mut coords, &mut routed] {
                        c[2] -= rows_drop;
                        c[3] -= rows_drop;
                    }
                }
                // hud-complete.md 4.6: the map and the zoom row move with the strip at draw time (`map_bottom`).
                let _ = grow;
                let zoom = zoom_group.as_deref().is_some_and(|g| script.under(e, g));
                if matches!(kind, Kind::Map) {
                    map_b_data = e.coords[3];
                }
                items.push(Item { zoom, widget, id: e.id, layer, coords: if job { e.coords } else { coords }, routed: if job { e.coords } else { routed }, jobbed: e.coords, job, kind });
            }
        }
        anyhow::ensure!(items.iter().any(|i| matches!(i.kind, Kind::Map)), "the route advisor script has no map unit");
        items.sort_by_key(|i| (i.widget as u8, i.layer));
        let style = MapStyle::load(vfs);
        super::route::set_color(style.navigation);
        let roads = RoadMap::shared(vfs, graph, &style);
        let driven = super::driven::Driven::new(graph, style.discovered, roads.clone());
        let (segments, sectors, quads) = super::map::build_segments(graph, &roads, &style);
        o.set_lines(r, &segments).context("the map's roads")?;
        let cities = Arc::new(Mutex::new(Vec::new()));
        super::map::load_cities(vfs.clone(), game.to_path_buf(), cities.clone());
        let shields = super::shields::Shields::load(vfs.clone(), game.to_path_buf());
        println!("ots play: route advisor from the game's UI files; map of {} road segments and {} prefab polygons in {} sectors ({:.1} MiB on the GPU)", segments.len(), quads.len(), sectors.len(), std::mem::size_of_val(&segments[..]) as f64 / 1048576.0);
        let map = MapData { sectors, total: segments.len() as u32, style, quads, cities, shields };
        let arrow = assets.mat(vfs, o, r, "/material/ui/map/player.mat");
        let tick = assets.mat(vfs, o, r, &tick_spec.material);
        let dial_color = assets.color("@@clr_txt@@").unwrap_or([236, 236, 236, 255]);
        let font_normal = assets.load_font(vfs, o, r, "/font/normal.font");
        let font_small = assets.load_font(vfs, o, r, "/font/small.font");
        // Full scale: the engine limit rounded up to the next 1000 rpm (specs/hud-driving.md 3).
        let (step, rpm_scale, divisor) = crate::hud_stock::dial(rpm_limit); // HUD lane: dial steps (hud-driving.md 3)
        let sel = assets.color("@@clr_sel@@").unwrap_or([250, 176, 3, 255]);
        Ok(Adviser {
            bars: Default::default(),
            dial_step: [step, divisor],
            sel, assets, items, map, world: WorldMap::new(), arrow, tick, tick_spec, dial_color, font_normal, font_small, dial_label, metric, ets2: game.join("bin/win_x64/eurotrucks2.exe").is_file() || game.to_string_lossy().to_lowercase().contains("euro truck"), rpm_scale, zoom_step: std::env::var("OTS_MINIMAP_LEVEL").ok().and_then(|v| v.parse().ok()).filter(|l| *l < MINI_STEPS).unwrap_or(MINI_START), hours: None, clock: AdvisorClock::new(FIXED_HOUR), lights: false, lamp_test: false, limit: crate::hud_stock::LimitSign::default(), limit_age: f64::INFINITY, finances: Default::default(), damage_cache: Default::default(), map_b_data, zones: adviser_parity::zone_names(vfs), country: 0, vfs: vfs.clone(), job_icon: None, card: CardText { generation: u64::MAX, ..CardText::default() }, places: city_places(vfs), rest: super::status::Rest::load(vfs), rest_bar, damage_row, driven })
    }

    /// What the world shows this frame: the clock's hour (none while it is off) and whether the truck's lights are on.
    /// Before the frame: makes the job card's cargo picture when the cargo changed (needs the renderer, which `draw` has not).
    pub fn sync_job(&mut self, o: &mut Overlay, r: &mut Renderer) {
        self.map.shields.sync(o, r);
        // The card is cloned only when it was set again, not every frame.
        let generation = super::route::job_generation();
        if generation == self.card.generation {
            return;
        }
        let card = super::route::job();
        self.card = CardText::of(generation, card.as_ref(), self.ets2, &self.places);
        let Some(card) = card else { return };
        if self.job_icon.as_ref().is_some_and(|(token, _)| *token == card.cargo) {
            return;
        }
        let src = format!("<img src=/material/ui/cargo_icons/{}.mat xscale=stretch yscale=stretch>", card.cargo);
        let markup = self.assets.compile(&self.vfs, o, r, &src);
        self.job_icon = Some((card.cargo, markup));
    }

    pub fn set_world(&mut self, hours: Option<f32>, lights: bool) {
        self.hours = hours;
        self.lights = lights;
    }

    /// Moves the open world map: `east` and `south` metres from where it is, at `scale` metres per design unit (for pictures).
    pub fn place_map(&mut self, east: f64, south: f64, scale: f64) {
        self.world.place(east, south, scale);
    }

    /// Whether the world map is up.
    pub fn map_open(&self) -> bool {
        self.world.open
    }

    /// Opens the world map (for pictures).
    pub fn open_map(&mut self, pos: [f64; 3]) {
        if !self.world.open {
            self.world.toggle(pos);
        }
    }

    /// Builds this frame's quads. `window` is the window's size in pixels.
    pub fn draw(&mut self, o: &mut Overlay, window: (f32, f32), s: &TruckState, graph: &Graph, dt: f64, input: UiInput) {
        let (w, h) = window;
        let u = h / DESIGN_HEIGHT;
        // The GPS panel keeps to the right edge, the tachometer to the left.
        let right = w - DESIGN_WIDTH * u;
        let [qx, qy, qz, qw] = s.orientation;
        let forward = [-2.0 * (qx * qz + qw * qy), -(1.0 - 2.0 * (qx * qx + qy * qy))];
        if input.zoom_cycle {
            self.zoom_step = (self.zoom_step + 1) % MINI_STEPS; // F5: +1 mod 4 (hud-complete.md 4.7)
        }
        if input.map_toggle {
            self.world.toggle(s.position);
        }
        let (day, hours) = self.clock.update(self.hours, dt, self.metric);
        crate::hud::clock_shown(hours); // the dash clock reads this one
        self.limit_age += dt;
        if self.limit_age > 0.25 {
            self.limit_age = 0.0;
            // The state under the truck: any road within 400 m (a yard is off the lanes), for the clock's zone.
            if let Some(c) = graph.nearest(s.position, 1.0).filter(|hit| hit.distance < 400.0).map(|hit| graph.edges[hit.edge as usize].country).filter(|&c| c != 0) {
                self.country = c;
            }
            let hit = graph.nearest(s.position, 1.0);
            if let Some(hit) = hit.filter(|hit| hit.distance < 12.0) {
                self.driven.visit(o, graph, hit.edge); // driven.rs: the road under the truck turns to the driven color
            }
        }
        // hud-complete.md 4.2: the sign reads the truck's per-frame limit L from the enforcement lane; the HUD does not
        // look at lanes. With no L written the sign gets no update (hidden since the widget was built).
        if let Some(l) = crate::hud_stock::feed::limit_now() {
            self.limit.update(l, crate::hud_stock::unit_factor(self.metric));
        }

        // The texts this frame, formatted on the stack.
        let (mut speed, mut limit, mut clock, mut gear): (TextBuf<8>, TextBuf<8>, TextBuf<24>, TextBuf<8>) = (TextBuf::new(), TextBuf::new(), TextBuf::new(), TextBuf::new());
        // HUD lane (hud_stock.rs, specs/hud-driving.md 2.5 to 2.10): speed, limit, colour, clock, gear, fuel, rest, damage.
        use crate::hud_stock as hs;
        let unit = if self.metric { "km/h" } else { "mph" };
        let factor = hs::unit_factor(self.metric);
        let shown_speed = hs::display_speed(s.speed, factor);
        let _ = write!(speed, "{shown_speed}");
        let _ = write!(limit, "{}", self.limit.shown().unwrap_or(0));
        let mut speed_hex: TextBuf<8> = TextBuf::new();
        hs::write_abgr(&mut speed_hex, hs::speed_colour(s.speed, self.limit.shown(), hs::SPEED_WARNING, factor)); // 4.3
        let now_min = (u64::from(day) * 1440 + ((hours.rem_euclid(24.0) * 60.0 + 1e-4) as u64).min(1439)) % 10_080;
        let zone = self.zones.get(&self.country).map(String::as_str);
        // The zone offset is not loaded: with `g_time_zones` 0 (fresh profile) it is not used.
        let clock24 = hs::feed::clock24(self.ets2); // 3 and 4.4: `g_clock_24`
        hs::write_clock(&mut clock, hs::local_minutes(now_min, 0, hs::TIME_ZONES), clock24, zone, hs::TIME_ZONES);
        let (reverse, crawl_f, crawl_r) = hs::feed::gearbox_now();
        hs::write_gear(&mut gear, s.gear, None, reverse, crawl_f, crawl_r, hs::auto_prefix(hs::feed::transmission_now()));
        let (fuel_v, fuel_warn) = hs::feed::fuel_now().unwrap_or((1.0, false));
        let mut fuel_text: TextBuf<16> = TextBuf::new();
        let _ = write!(fuel_text, "{fuel_v}");
        let fuel_color = if fuel_warn { "@@clr_red@@" } else { "@@clr_white@@" };
        let parking = s.flags & 2 != 0 || self.lamp_test;
        // Status (ui/status.rs): the balance, and the time to the mandatory break on the advisor's clock; the rules
        // hook's fatigue and break minutes replace it once it runs.
        self.rest.tick(day, hours);
        let (mut money, mut rest_left): (TextBuf<24>, TextBuf<12>) = (TextBuf::new(), TextBuf::new());
        let dt_us = (dt * 1e6) as i64;
        // hud-complete.md 6.1: the balance, or for 4.5 s after a change the change with its sign in green or red.
        let currency = if self.ets2 { "\u{20ac}" } else { "$" };
        let money_color = match self.finances.frame(super::status::balance(), dt_us) {
            hs::MoneyShown::Balance(v) => {
                super::status::amount(&mut money, v, currency);
                "@@clr_txt@@"
            }
            hs::MoneyShown::Change(c, rise) => {
                hs::write_change(&mut money, c, currency);
                if rise { "@@clr_green@@" } else { "@@clr_red@@" }
            }
        };
        let (fatigue_fill, fatigue_red, break_red) = match hs::feed::fatigue_now() {
            Some((x, y)) => {
                let (fill, red) = hs::fatigue(x);
                (fill, red, hs::write_break(&mut rest_left, i64::from(y)))
            }
            None => (self.rest.fraction(), self.rest.spent(), hs::write_break(&mut rest_left, self.rest.left_min().round() as i64)),
        };
        let red = "@@clr_red@@";
        let (fatigue_color, break_icon, break_text) = (if fatigue_red { red } else { "@@clr_white@@" }, if break_red { red } else { "@@clr_white@@" }, if break_red { red } else { "@@clr_txt@@" });
        // Damage: truck, trailer, cargo as truncated percents, with the bars' hit animation.
        // Until the rules hook hands the damage in (the save's wear), the cache and the widget do not start: a value that
        // arrives late must not read as a hit.
        let damage = hs::feed::damage_now();
        let mut percents: [TextBuf<8>; 3] = [TextBuf::new(), TextBuf::new(), TextBuf::new()];
        for i in 0..3 {
            if let Some(damage) = damage {
                // 6.2: the player's cache sends event 12 0.7 s after a rise; the widget also polls every frame.
                let v = hs::damage_percent(damage[i]);
                if let Some((old, new)) = self.damage_cache[i].frame(v, dt_us) {
                    self.bars[i].event(old, new);
                }
                self.bars[i].frame(v, dt_us);
            }
            let _ = write!(percents[i], "{}%", self.bars[i].value());
        }

        // Freight hook (ui/route.rs): with a job's route up, the destination row shows and the map makes room for it.
        // The job card (specs/hud-driving.md 2.3) and the arrival strip under the map (2.4): texts of this frame.
        // The card's texts are made in `sync_job` when the card changes; this frame only formats into fixed buffers.
        let job_on = self.card.on;
        crate::hud_notice::job(job_on);
        // HUD lane (2.4): the distance in the display length unit, whatever unit the freight hook handed in.
        let eta = super::route::eta();
        let mut week: TextBuf<32> = TextBuf::new();
        super::status::week(&mut week, day, currency);
        let mut strip: TextBuf<96> = TextBuf::new();
        // HUD lane (hud-driving.md 2.4): "<arrival clock>; <time left>; <distance>", minutes and distance half up.
        // The numbers are the GPS route's shown pair, rounded as gps-complete.md 8.3 says.
        // hud-complete.md 4.6: shown with a route, `g_gps_navigation` >= 3 and `g_adviser_eta` != 0.
        if let Some((left_s, metres, _miles)) = eta.filter(|_| hs::strip_shown(true, hs::GPS_NAVIGATION, hs::ETA_MODE)) {
            hs::write_strip(&mut strip, now_min, left_s, metres, !self.metric, clock24, zone);
        }
        let strip_on = !strip.as_str().is_empty();
        let has_route = strip_on;
        // 4.6: the map's bottom: the strip's top (b 15 + its text height, 27 to 55) or 20 with the strip hidden.
        let strip_h = self.font_normal.map(|f| self.assets.font(f)).map_or(0.0, |f| f.vert_span * f.scale);
        let map_b = hs::map_bottom(strip_on.then_some(strip_h));
        let map_shift = self.map_b_data - map_b;
        // 6.2: the damage groups: truck; trailer while the truck's own trailer reference is set (our jobs always bring one);
        // cargo while that trailer carries cargo or the job has cargo.
        let (trailer_ref, cargo_kg) = hs::feed::trailer_now().unwrap_or((job_on, 0.0));
        let groups = hs::damage_groups(true, trailer_ref || job_on, cargo_kg, job_on);
        let adviser_alpha = hs::feed::adviser_alpha();
        let (c_name, c_mass, c_pay, c_dest) = (&self.card.name, &self.card.mass, &self.card.pay, &self.card.dest);
        // The card's time line is the job's own signed minutes to the deadline (2.3), not the route's ETA: none until the
        // job lane hands it in.
        let mut c_time: TextBuf<24> = TextBuf::new();
        let mut c_color: TextBuf<8> = TextBuf::new();
        if let Some(m) = hs::feed::job_minutes_now().filter(|_| job_on) {
            hs::write_abgr(&mut c_color, hs::write_job_time(&mut c_time, i64::from(m)));
        }
        if let Some((open, center, scale)) = super::route::take_map() {
            self.world.show(open, center, scale);
        }
        let assets = &self.assets;
        let percent_w = self.font_normal.map_or(18.0 * u, |f| assets.font(f).width(assets.font(f).scale * u, "0%"));
        let mut lamp_x = 0.0f32;
        for item in &self.items {
            let shift = if item.widget == Widget::Gps { right } else { 0.0 };
            if item.job && !job_on {
                continue;
            }
            let [l, r, t, b] = if job_on && item.widget == Widget::Gps { item.jobbed } else if has_route { item.routed } else { item.coords };
            let (t, b) = match item.kind {
                Kind::Map if item.widget == Widget::Gps => (t, map_b),
                _ if item.zoom => (t - map_shift, b - map_shift),
                _ => (t, b),
            };
            let mut rect = [l * u + shift, h - t * u, (r - l) * u, (t - b) * u];
            match item.id {
                // No trailer state reaches the advisor yet: the row is the truck's alone, its bar up to the row's margin.
                id if TRAILER_DAMAGE.contains(&id) && !groups[1] => continue,
                id if CARGO_DAMAGE.contains(&id) && !groups[2] => continue,
                // Stock lays the row out again: the percent's box is as wide as its text, the bar starts the row's gap
                // after it and ends at the padding that follows the truck's part (measured on a stock frame: 1193 to 1410).
                5012 if !groups[1] && !groups[2] => rect[2] = percent_w,
                5014 if !groups[1] && !groups[2] => {
                    rect[0] = self.damage_row[0] * u + shift + percent_w + self.damage_row[1] * u;
                    rect[2] = self.damage_row[2] * u + shift - rect[0];
                }
                // The fatigue bar's white part is as long as the time left.
                1104 => rect[2] = self.rest_bar * u * fatigue_fill,
                _ => {}
            }
            if item.widget == Widget::Lamps {
                // The lamp bar holds only the lamps that are on, packed from the left.
                let hazard = crate::truck_lights::last().hazard; // lights hook (truck_lights.rs): the hazard lamp
                if !parking && !hazard {
                    continue;
                }
                match item.id {
                    1001 => rect[2] = (7.0 + 24.0 + 7.0 + if parking && hazard { 27.0 } else { 0.0 }) * u,
                    1030 | 1080 if (item.id == 1030 && parking) || (item.id == 1080 && hazard) => {
                        rect[0] = (172.0 + 7.0) * u + lamp_x;
                        lamp_x += rect[2] + 3.0 * u;
                    }
                    _ => continue,
                }
            }
            match &item.kind {
                Kind::Panel(color) => panel(o, rect, 4.0 * u, crate::hud_stock::panel_colour(item.id, *color, adviser_alpha)),
                Kind::Map => {
                    let driven = &self.driven;
                    self.map.mini(o, rect, s.position, forward, self.zoom_step, u, self.arrow.as_ref(), driven.roads(), &|item| driven.seen(item));
                }
                Kind::Text(markup, own) => {
                    let mut args: [&str; 4] = [""; 4];
                    for (i, v) in own.iter().take(4).enumerate() {
                        args[i] = v.as_str();
                    }
                    match item.id {
                        1301 | 2301 => args = [speed.as_str(), unit, speed_hex.as_str(), ""],
                        1302 if self.limit.shown().is_none() => continue,
                        1302 => args[0] = limit.as_str(),
                        1101 => args[0] = clock.as_str(),
                        4020 => args = [money.as_str(), week.as_str(), money_color, ""],
                        1108 => args[0] = fatigue_color,
                        1107 => args[0] = break_icon,
                        1106 => args = [rest_left.as_str(), break_text, "", ""],
                        5012 | 5022 | 5032 => args[0] = percents[((item.id - 5012) / 10) as usize].as_str(),
                        1401 => args[0] = "F5",
                        1200 if !strip_on => continue,
                        1200 => args[0] = strip.as_str(),
                        7011 => args[0] = c_name.as_str(),
                        7012 => args[0] = c_mass.as_str(),
                        7013 => args[1] = c_pay.as_str(),
                        7021 => args[0] = c_dest.as_str(),
                        7031 if c_time.as_str().is_empty() => continue,
                        7031 => args = [c_time.as_str(), c_color.as_str(), "", ""],
                        2302 => args[0] = gear.as_str(),
                        2403 => args = [fuel_text.as_str(), fuel_color, "", ""],
                        2406 => args[0] = fuel_color,
                        _ => {}
                    }
                    let markup = match (&self.job_icon, item.id) {
                        (Some((_, icon)), 7010) => icon,
                        _ => markup,
                    };
                    assets.draw(o, markup, &args, rect, u, 1.0);
                    // The damage bars' amber (new value) and red (shown value) layers over the grey track (2.2).
                    if let 5014 | 5024 | 5034 = item.id {
                        let (amber, red) = self.bars[((item.id - 5014) / 10) as usize].layers();
                        o.rect(rect[0], rect[1], (rect[2] * amber).round(), rect[3], self.sel);
                        o.rect(rect[0], rect[1], (rect[2] * red).round(), rect[3], super::super::hud_stock::RED);
                    }
                }
                Kind::Lamp(off, on) => {
                    // The low beam from the light switch; turn signals and the high beam from `truck_lights.rs`.
                    let lit = crate::truck_lights::lamp(item.id).unwrap_or(item.id == 2402 && self.lights); // lights hook (truck_lights.rs)
                    assets.draw(o, if lit { on } else { off }, &[""; 4], rect, u, 1.0);
                }
                Kind::Needle { img, angles, values, reference } => {
                    let pivot = [rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5];
                    let angle = |rpm: f32| (angles[0] + (angles[1] - angles[0]) * (rpm / self.rpm_scale).clamp(0.0, 1.0)).to_radians();
                    let _ = values;
                    // The dial: a mark and a number every 500 rpm from 0, using `id: 2110` geometry from `adviser_tachometer.sii`.
                    let radius = (self.dial_label[0] * self.dial_label[0] + self.dial_label[1] * self.dial_label[1]).sqrt() * u;
                    let tick_angles = self.tick_spec.angles_deg;
                    let tick_angle = |rpm: f32| (tick_angles[0] + (tick_angles[1] - tick_angles[0]) * (rpm / self.rpm_scale).clamp(0.0, 1.0)).to_radians();
                    let mut mark = 0.0;
                    while mark <= self.rpm_scale + 1.0 {
                        let a = tick_angle(mark);
                        if let Some(tick) = &self.tick {
                            needle(o, tick, pivot, self.tick_spec.reference, a, u);
                        }
                        if let Some(font) = self.font_small.map(|f| assets.font(f)) {
                            let mut text: TextBuf<4> = TextBuf::new();
                            let _ = write!(text, "{:.0}", mark / self.dial_step[1]);
                            let px = font.scale * u;
                            let at = adviser_parity::dial_label_origin(pivot, a, radius, font.width(px, text.as_str()), font.ascent * px);
                            font.draw(o, at[0], at[1], px, self.dial_color, text.as_str());
                        }
                        mark += self.dial_step[0];
                    }
                    needle(o, img, pivot, *reference, angle(s.rpm), u);
                }
            }
        }

        if self.world.open {
            self.world.input(&self.map.style, window, u, input.drag, input.wheel, input.cursor);
            self.world.draw(o, &self.map, window, u, s.position, forward, self.font_normal.map(|f| assets.font(f)), self.arrow.as_ref());
        }
    }
}

/// A needle or dial mark: the image hangs below the pivot with its near edge
/// `-reference[1]` units out and its left edge `reference[0]` units left of
/// the axis, then turns clockwise by `angle` (0 points down). Which edge the
/// reference means is not written anywhere; the near edge matches a stock picture.
fn needle(o: &mut Overlay, img: &Img, pivot: [f32; 2], reference: [f32; 2], angle: f32, u: f32) {
    let (c, s) = (angle.cos(), angle.sin());
    let corner = |x: f32, y: f32| [pivot[0] + (x * c - y * s) * u, pivot[1] + (x * s + y * c) * u];
    let (w, h) = (img.natural[0], img.natural[1]);
    let (x0, y0) = (-reference[0], -reference[1]);
    let (x1, y1) = (x0 + w, y0 + h);
    for (atlas, tint) in img.layers.iter().flatten() {
        o.image_corners(*atlas, [corner(x0, y0), corner(x1, y0), corner(x0, y1), corner(x1, y1)], [0.0, 0.0, 1.0, 1.0], *tint);
    }
}

/// A rectangle with rounded corners of `radius` pixels, from solid strips.
pub fn panel(o: &mut Overlay, [x, y, w, h]: [f32; 4], radius: f32, color: [u8; 4]) {
    let (x, y, w, h) = (x.round(), y.round(), w.round(), h.round());
    let rows = radius.round().clamp(0.0, 12.0).min(h * 0.5) as i32;
    let rad = rows as f32;
    for i in 0..rows {
        // How far the corner's arc is from the side on this row of pixels.
        let dy = rad - (i as f32 + 0.5);
        let inset = (rad - (rad * rad - dy * dy).max(0.0).sqrt()).round();
        o.rect(x + inset, y + i as f32, w - 2.0 * inset, 1.0, color);
        o.rect(x + inset, y + h - 1.0 - i as f32, w - 2.0 * inset, 1.0, color);
    }
    o.rect(x, y + rad, w, h - 2.0 * rad, color);
}

#[cfg(test)]
mod card_text_tests {
    use super::CardText;
    use crate::ui::route::JobCard;

    /// The card's pay carries the euro sign in metric (ETS2), not the six characters "{20ac}".
    #[test]
    fn card_pay_uses_the_currency_sign() {
        let places = std::collections::HashMap::new();
        let card = JobCard { cargo: "hay_bales".into(), name: String::new(), mass_kg: 9_000.0, pay: 12_340.4, city: "berlin".into(), company: "Posped".into() };
        let t = CardText::of(3, Some(&card), true, &places);
        assert_eq!(t.pay, "\u{20ac}12,340");
        assert!(t.on && t.generation == 3);
        assert_eq!(CardText::of(3, Some(&card), false, &places).pay, "$12,340");
        assert!(!CardText::of(4, None, true, &places).on);
    }
}

/// City token -> the destination line's place, "San Diego (CA)": `city_name` of the city's def and `country_code` of
/// its state's def (`/def/country.sii`). Destination format "<city> (<code>) <company>" set by the coordinator
/// 2026-12-08 from the stock still; the RE question is in run/lanes/re-questions.md. Read once at start-up.
fn city_places(vfs: &wts_formats::vfs::Vfs) -> std::collections::HashMap<String, String> {
    let codes: std::collections::HashMap<String, String> = wts_formats::defs::units(vfs, "/def/country.sii")
        .iter()
        .filter_map(|u| Some((u.name.rsplit('.').next().unwrap_or("").to_string(), u.get("country_code")?.trim().trim_matches('"').to_string())))
        .collect();
    wts_formats::defs::definitions(vfs, "/def", "city")
        .into_iter()
        .filter_map(|(token, u)| {
            let name = u.get("city_name")?.trim().trim_matches('"').to_string();
            let code = u.get("country").and_then(|c| codes.get(c.trim())).filter(|c| !c.is_empty());
            Some((token, match code { Some(c) => format!("{name} ({c})"), None => name }))
        })
        .collect()
}

/// The card's destination line: the place from [`city_places`] (the token tidied when the city has no def), then the company.
fn dest_line(places: &std::collections::HashMap<String, String>, city: &str, company: &str) -> String {
    let place = places.get(city).cloned().unwrap_or_else(|| super::route::cargo_name(city));
    if company.is_empty() { place } else { format!("{place} {company}") }
}

#[cfg(test)]
mod dest_tests {
    #[test]
    fn destination_is_city_code_then_company() {
        let places = std::collections::HashMap::from([("san_diego".to_string(), "San Diego (CA)".to_string())]);
        assert_eq!(super::dest_line(&places, "san_diego", "GPW"), "San Diego (CA) GPW");
        assert_eq!(super::dest_line(&places, "san_diego", ""), "San Diego (CA)");
    }

    #[test]
    fn card_shows_the_cargo_definitions_name() {
        let card = crate::ui::route::JobCard { cargo: "util_pole".into(), name: "Utility Poles".into(), ..Default::default() };
        assert_eq!(super::CardText::of(1, Some(&card), false, &Default::default()).name, "Utility Poles");
    }
}
