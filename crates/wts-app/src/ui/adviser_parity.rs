//! Parity helpers for Route Advisor layout, dial scaling, clock, and panel alpha
//! (`docs/ui.md`, matching `/ui/adviser_gps.sii` and `/ui/adviser_tachometer.sii`
//! against stock screenshots under `A:/dev/wts-parity/`).

use super::Script;

/// Base opacity for `FF1E1E1E` UI panels, measured on stock ATS crops (`stock-gps.png`:
/// road `[134, 129, 123]` -> panel `[68, 65, 61]`, `a ~ 0.635..0.667`; `stock-2200-gps.png`:
/// `[66, 57, 36]` -> `[43, 39, 32]`, `a ~ 0.639..0.667`; mean `0.651` -> `166 / 255`).
pub const MEASURED_PANEL_ALPHA: u8 = 166;

/// Dial tick gauge geometry parsed from `id: 2110` in `/ui/adviser_tachometer.sii`.
#[derive(Debug, Clone, PartialEq)]
pub struct DialTickSpec {
    pub material: String,
    pub angles_deg: [f32; 2],
    pub reference: [f32; 2],
}

impl Default for DialTickSpec {
    fn default() -> Self {
        Self {
            material: "/material/ui/adviser/tick_mark.mat".into(),
            angles_deg: [70.0, 291.0],
            reference: [3.0, -65.0],
        }
    }
}

impl DialTickSpec {
    pub fn from_script(script: &Script) -> Self {
        let mut out = Self::default();
        let Some(e) = script.by_id(2110) else { return out };
        let num = |k: &str| e.unit.get(k).and_then(super::script_number);
        if let Some(m) = e.unit.get("material").map(str::trim).filter(|s| !s.is_empty()) {
            out.material = m.trim_matches('"').to_string();
        }
        if let (Some(a), Some(b)) = (num("min"), num("max")) {
            out.angles_deg = [a, b];
        }
        if let (Some(x), Some(y)) = (num("xref_pos"), num("yref_pos")) {
            out.reference = [x, y];
        }
        out
    }
}

/// Top-left draw coordinates `[x, y]` for a dial label centered on `(pivot + radial)`
/// using the font's cap-height ascent so `0` and top scale marks sit even with their ticks.
pub fn dial_label_origin(pivot: [f32; 2], angle_rad: f32, radius_px: f32, text_w: f32, ascent_px: f32) -> [f32; 2] {
    let at_x = pivot[0] - angle_rad.sin() * radius_px;
    let at_y = pivot[1] + angle_rad.cos() * radius_px;
    [(at_x - text_w * 0.5).round(), (at_y - ascent_px * 0.5).round()]
}

/// Computes panel/box `[r, g, b, a]` from a layout `txt.window.bcg_rect4` hex color.
///
/// Opaque script backgrounds (`FF1E1E1E`) take `base_panel_alpha` (`MEASURED_PANEL_ALPHA`),
/// while explicit translucent boxes (e.g. `9A595959` speed box in `adviser_gps.sii`) preserve
/// their encoded script alpha so they stand out cleanly above the dark backdrop.
pub fn panel_color(rgba: [u8; 4], base_panel_alpha: u8) -> [u8; 4] {
    let a = if rgba[3] == 255 {
        base_panel_alpha
    } else {
        rgba[3]
    };
    [rgba[0], rgba[1], rgba[2], a]
}

/// Tracks the Route Advisor clock (`id: 1101`) cleanly even when world lighting is held fixed.
pub struct AdvisorClock {
    day: u32,
    hours: f32,
    last_world: Option<f32>,
}

impl AdvisorClock {
    pub fn new(initial_hour: f32) -> Self {
        Self { day: 0, hours: initial_hour.rem_euclid(24.0), last_world: None }
    }

    /// Updates `(day, hours)`: follows `world_hours` when active (`--time` / `T`/`G`/`Y`),
    /// otherwise advances at ATS/ETS2 map time scale (`20` or `19` game s per real s) from `13:00`.
    pub fn update(&mut self, world_hours: Option<f32>, dt: f64, metric: bool) -> (u32, f32) {
        if let Some(h_raw) = world_hours {
            let h = h_raw.rem_euclid(24.0);
            let prev = self.last_world.unwrap_or(self.hours);
            if h - prev < -12.0 {
                self.day = (self.day + 1) % 7;
            } else if h - prev > 12.0 {
                self.day = (self.day + 6) % 7;
            }
            self.hours = h;
            self.last_world = Some(h);
        } else {
            self.last_world = None;
            let rate = if metric { 19.0 / 3600.0 } else { 20.0 / 3600.0 };
            let next = self.hours as f64 + dt.max(0.0) * rate;
            if next >= 24.0 {
                self.day = (self.day + 1) % 7;
            }
            self.hours = (next % 24.0) as f32;
        }
        (self.day, self.hours)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_advances_at_game_scale_when_world_clock_is_fixed_and_rolls_day() {
        let mut c = AdvisorClock::new(23.95);
        // Advance 20 real seconds at ATS rate (~400 game seconds = ~6.67 game min -> past midnight).
        let (day, hours) = c.update(None, 20.0, false);
        assert_eq!(day, 1);
        assert!(hours < 0.2);

        // Switching to explicit world clock crossing back across midnight rolls day cleanly.
        let (day2, _) = c.update(Some(23.8), 0.0, false);
        assert_eq!(day2, 0);
    }

    #[test]
    fn panel_alpha_scales_translucent_boxes_cleanly() {
        assert_eq!(panel_color([30, 30, 30, 255], 180), [30, 30, 30, 180]);
        assert_eq!(panel_color([89, 89, 89, 154], 180), [89, 89, 89, 154]);
    }

    #[test]
    #[ignore]
    fn measure_stock_advisor_pixels() {
        for (label, path) in [
            ("stock-gps", "A:/dev/wts-parity/gemini-advisor/stock-gps.png"),
            ("stock-2200-gps", "A:/dev/wts-parity/gemini-advisor/stock-2200-gps.png"),
            ("stock-tach", "A:/dev/wts-parity/gemini-advisor/stock-tach.png"),
            ("stock-2200-tach", "A:/dev/wts-parity/gemini-advisor/stock-2200-tach.png"),
        ] {
            let f = std::fs::File::open(path).unwrap();
            let decoder = png::Decoder::new(std::io::BufReader::new(f));
            let mut reader = decoder.read_info().unwrap();
            let mut buf = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut buf).unwrap();
            let (w, h) = (info.width as usize, info.height as usize);
            let bpp = match info.color_type {
                png::ColorType::Rgba => 4,
                png::ColorType::Rgb => 3,
                _ => panic!("unexpected color type"),
            };
            let px = |x: usize, y: usize| -> [u8; 3] {
                let i = (y * w + x) * bpp;
                [buf[i], buf[i + 1], buf[i + 2]]
            };
            println!("=== {label} ({w}x{h}) ===");
            if label.contains("gps") {
                // Sample road above top-right panel edge vs panel interior vs speed box interior.
                let out_road = px(w / 2, 10);
                let panel = px(w / 2, h / 4);
                let speed_box = px(95, 115);
                println!("  outside={out_road:?} panel={panel:?} speed_box={speed_box:?}");
                // Estimate alpha a for out = background B, panel = a*30 + (1-a)*B:
                for c in 0..3 {
                    let b = out_road[c] as f32;
                    let p = panel[c] as f32;
                    if (b - 30.0).abs() > 5.0 {
                        println!("  ch{c} est alpha = {:.3}", (b - p) / (b - 30.0));
                    }
                }
            } else {
                // Sample road outside tach vs panel interior, and scan white tick/label coords.
                let out_road = px(w - 15, 15);
                let panel = px(w / 2, 40);
                println!("  outside={out_road:?} panel={panel:?}");
                let mut bright_xs = Vec::new();
                for y in 0..h {
                    for x in 0..w {
                        let p = px(x, y);
                        if p[0] > 210 && p[1] > 210 && p[2] > 210 && y > 40 && y < h - 30 {
                            bright_xs.push((x, y));
                        }
                    }
                }
                if let (Some(min_x), Some(max_x), Some(min_y)) = (
                    bright_xs.iter().min_by_key(|p| p.0),
                    bright_xs.iter().max_by_key(|p| p.0),
                    bright_xs.iter().min_by_key(|p| p.1),
                ) {
                    println!("  dial bounds left={min_x:?} right={max_x:?} top={min_y:?}");
                }
            }
        }
    }
}

/// The zone abbreviation of every state, by country id: its `time_zone_name` (a localization key such as
/// `@@tz_pdt@@`) in `def/country/<state>.sui`. PLACEHOLDER (specs/hud-driving.md 5): the text comes from the key's
/// name, not from the locale file; the zone offset is not added to the clock (what base time the game clock is
/// stays open); `secondary_time_zone_area` rectangles and the summer-time rule are not read.
pub fn zone_names(vfs: &wts_formats::vfs::Vfs) -> std::collections::HashMap<u8, String> {
    let mut out = std::collections::HashMap::new();
    let (files, _) = vfs.list("def/country");
    for f in files.iter().filter(|f| f.ends_with(".sii") || f.ends_with(".sui")) {
        let units = wts_formats::defs::units(vfs, &format!("def/country/{f}"));
        let id = units.iter().find_map(|u| u.get("country_id").and_then(|v| v.trim().parse::<u8>().ok()));
        let name = units.iter().find_map(|u| u.get("time_zone_name").and_then(|v| zone_abbreviation(v)));
        if let (Some(id), Some(name)) = (id, name) {
            out.insert(id, name);
        }
    }
    out
}

/// `"@@tz_pdt@@"` to `PDT`.
pub fn zone_abbreviation(key: &str) -> Option<String> {
    let k = key.trim().trim_matches('"').trim_matches('@').strip_prefix("tz_")?;
    (!k.is_empty()).then(|| k.to_ascii_uppercase())
}

#[cfg(test)]
mod zone_tests {
    use super::zone_abbreviation;

    #[test]
    fn zone_key_becomes_the_abbreviation() {
        assert_eq!(zone_abbreviation("\"@@tz_pdt@@\"").as_deref(), Some("PDT"));
        assert_eq!(zone_abbreviation("@@tz_mst@@").as_deref(), Some("MST"));
        assert_eq!(zone_abbreviation("PST"), None);
    }
}
