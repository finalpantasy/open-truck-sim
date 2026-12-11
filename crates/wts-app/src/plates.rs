//! License plafind(|u| u.get("type").is_some_and(|t| t.trim() == kind));es on the truck in `ots play` (docs/truck-model.md, "Dash screens and license
//! plates").
//!
//! The chassis has two locators, `f_lp` and `r_lp`, with the hookups `license.plate` and
//! `license.plate_rear`. The plate model is the game's `/vehicle/truck/share/lp_proxy.pmd`, a
//! 0.32 by 0.16 m quad whose material binds a placeholder picture (`driver_plate_back.tobj`);
//! the game replaces that picture with the plate it makes. Here it is made the same way from
//! the game's files:
//! - `/def/country/<state>/license_plates.sii` has one `license_plate_data` unit per plate
//!   type with `templates[]` (one character per plate character: a digit `N` picks a random
//!   entry of the list `defN[]`, any other character is printed as it is), and the background
//!   names `background_front` and `background_rear` (a `.mat` under `/material/ui/lp/<state>/`);
//! - the characters are set in `/font/license_plate/<state>.font`, a distance field font.
//!
//! The game picks the text at random per profile; here it is fixed by a seed, so the plate is
//! the same on every start. A tractor takes the `truck` type (California: an apportioned plate,
//! "AP" and five digits). Where the text sits on the background is not in the files: it is
//! centered, character height 46 percent of the plate (the height of a US plate's characters
//! against the plate, 6 mm of 12 inches scaled), shrunk to fit if needed. Open: reader question NG-8; the
//! background's own lettering sits above and below.

use std::sync::OnceLock;

use wts_cook::CookedTexture;
use wts_formats::vfs::Vfs;

use super::cpu_ui::{self, Canvas, Ui};

pub fn enabled() -> bool {
    std::env::var("OTS_PLATES").map_or(true, |v| v.trim() != "0")
}

/// Hands the two plate parts (source tag, locator) to the truck model.
pub fn add_parts(add: &mut dyn FnMut(String, &str)) {
    if enabled() {
        add("plate:front".into(), "f_lp");
        // The chassis models name their rear plate locator `lp`, `r_lp` or `r_plate_l`.
        add("plate:rear".into(), "r_bumper:r_lp|lp|r_lp|r_plate_l");
    }
}

/// The state of the start position.
fn state() -> String {
    std::env::var("OTS_PLATE_STATE").unwrap_or_else(|_| "california".into())
}

const SIZE: (usize, usize) = (512, 256);
const SEED: u64 = 0x5eed_1a7e;

/// The plate text from the state's template of `kind` (`truck`).
pub fn text(vfs: &Vfs, state: &str, kind: &str) -> String {
    let units = wts_formats::defs::units(vfs, &format!("/def/country/{state}/license_plates.sii"));
    let unit = units.iter().find(|u| u.get("type").is_some_and(|t| t.trim() == kind));
    let Some(u) = unit else { return "AP12345".into() };
    let template = u.all("templates").next().map_or("", |t| t.trim().trim_matches('"')).to_string();
    let mut rng = SEED;
    let mut next = move || {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (rng >> 33) as usize
    };
    template
        .chars()
        .map(|c| match c.to_digit(10) {
            Some(d) => {
                let key = format!("def{d}");
                let list: Vec<&str> = u.all(&key).map(|s| s.trim().trim_matches('"')).collect();
                if list.is_empty() { c.to_string() } else { list[next() % list.len()].to_string() }
            }
            None => c.to_string(),
        })
        .collect()
}

/// The plate picture of a plate type of the state's `license_plates.sii` (`truck`, `trailer`).
pub fn texture_kind(vfs: &Vfs, front: bool, kind: &str) -> CookedTexture {
    let state = state();
    let units = wts_formats::defs::units(vfs, &format!("/def/country/{state}/license_plates.sii"));
    let unit = units.iter().find(|u| u.get("type").is_some_and(|t| t.trim() == "truck"));
    let key = if front { "background_front" } else { "background_rear" };
    let background = unit.and_then(|u| u.get(key)).map(|b| b.trim().trim_matches('"').to_string()).unwrap_or_else(|| if front { "front".into() } else { "rear".into() });
    let mut ui = Ui::default();
    let mut canvas = Canvas::new(SIZE.0 * 2, SIZE.1 * 2);
    canvas.clear([196, 201, 210, 255]); // the plate's rounded corners are transparent in its picture
    if let Some(p) = ui.pic(vfs, &format!("/material/ui/lp/{state}/{background}.mat")) {
        let pic = ui.pic_ref(p);
        canvas.pic(pic, [0.0, 0.0, canvas.w as f32, canvas.h as f32], [0.0, 0.0, 1.0, 1.0], [255; 4]);
    }
    let s = text(vfs, &state, kind);
    let font = format!("/font/license_plate/{state}.font");
    if let Some((span, _)) = ui.font_info(vfs, &font) {
        let (w, h) = (canvas.w as f32, canvas.h as f32);
        // Character height 46 percent of the plate; font units to pixels from that, width permitting.
        let mut px = 0.46 * h / span;
        let width = ui.text_width(vfs, &font, px, &s);
        if width > 0.84 * w {
            px *= 0.84 * w / width;
        }
        let width = ui.text_width(vfs, &font, px, &s);
        ui.text(vfs, &mut canvas, &font, (w - width) * 0.5, h * 0.30, px, [24, 38, 92, 255], &s);
    }
    let rgba = canvas.reduce(SIZE.0, SIZE.1);
    if let Some(dir) = DUMP.get_or_init(|| std::env::var("OTS_DASH_DUMP").ok()) {
        super::dash::dump_png(dir, if front { "plate-front.png" } else { "plate-rear.png" }, SIZE, &rgba);
    }
    // The quad's V runs bottom up, as the game's own plate pictures are laid out: upside down in the texture.
    let mut flipped = Vec::with_capacity(rgba.len());
    for row in rgba.chunks_exact(SIZE.0 * 4).rev() {
        flipped.extend_from_slice(row);
    }
    cpu_ui::texture(SIZE.0, SIZE.1, flipped, 6)
}

static DUMP: OnceLock<Option<String>> = OnceLock::new();

/// How far a plate stands off its locator, metres, toward the way it faces (the quad faces -Z).
pub fn lift() -> f32 {
    std::env::var("OTS_PLATE_LIFT").ok().and_then(|v| v.parse().ok()).unwrap_or(-0.02)
}
