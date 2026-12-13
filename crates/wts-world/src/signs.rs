//! What a Sign item shows on its boards: route shields, arrows, frames and text.
//!
//! A sign model carries named area locators (`board1`, `ml3` ...). A sign template
//! (`/def/sign/templates*.sii` names the file) binds a board to an area and may put
//! items straight on an area; a board (`/def/sign/boards*.sii`) is a sheet of items
//! with a width and a height in metres. An item is an image out of an atlas, a line
//! of text in a bitmap font, or a nine-slice frame, placed by `coords_l/r/t/b` in
//! metres from the sheet's bottom left corner. The map item overrides single
//! attributes of single items (other text, another shield, an item switched off).
//!
//! Sources (public): the game's own definition files, which are plain text and name
//! every field used here (`sign_template`, `sign_template_board_binding`,
//! `sign_board_template`, `sign_template_text`, `sign_template_image`,
//! `sign_template_frame`, `sign_frame_template`, `image_atlas`, `sign_editable_area`);
//! the comment header of the game's `.font` files for the glyph table; TruckLib's
//! `Sign` item for the map side. The numbering of the override attributes is not
//! documented anywhere public: it was worked out from the kinds of values the stock
//! map stores per number (docs/signs.md has the table and how sure each row is).
//!
//! What comes out is flat quads in the sign model's frame, one material each: an
//! atlas or frame material (`ui.rfx`, drawn as a cut-out) or a font page
//! (`ui.font.msdf.rfx`, drawn blended). A colour rides on the material name as the
//! `#rrggbb` suffix the renderer multiplies by.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use glam::{Quat, Vec3};
use wts_formats::map::items::{Sign, SignValue};
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;

/// Metres between two neighbouring `z_order` layers, towards the reader.
const LAYER: f32 = 0.001;
/// Atlas pixels a glyph quad reaches past the glyph's ink, so the edge of the distance field is inside it.
const GLYPH_MARGIN: f32 = 2.0;

/// One flat quad in the sign model's frame.
pub struct Quad {
    /// Material name, with a `#rrggbb` colour suffix when tinted.
    pub material: String,
    /// Bottom left, bottom right, top right, top left as the reader sees it.
    pub corners: [Vec3; 4],
    pub uvs: [[f32; 2]; 4],
    pub normal: Vec3,
}

/// What one sign item resolved to.
#[derive(Default)]
pub struct Resolved {
    /// The item names a template (its boards are not part of the model's own texture).
    pub templated: bool,
    pub quads: Vec<Quad>,
    /// Items of the template that are meant to show (opacity above zero).
    pub wanted: usize,
    /// Items that produced quads.
    pub drawn: usize,
    /// What could not be built, one line each.
    pub problems: Vec<String>,
    /// Models that come with the template, in the sign model's frame: the stand (posts) and
    /// the panel of each board that has one.
    pub models: Vec<Placed>,
}

/// A model set in the sign model's frame.
pub struct Placed {
    pub pmd: String,
    pub look: String,
    pub variant: String,
    pub position: Vec3,
    pub rotation: Quat,
    /// The unit's `mass` in kg, 0 when it gives none: it adds to the sign's body (spec world-content-2 22.4 item 2.1).
    pub mass: f32,
}

#[derive(Clone, Debug)]
enum Kind {
    Text { text: String, font: String, size: f32, halign: u8, valign: u8, color: Option<u32>, opacity: f32, line_spacing: f32, letter_spacing: f32 },
    Image { atlas: String, index: u32, color: Option<u32>, opacity: f32, hflip: bool, vflip: bool },
    Frame { path: String, color: Option<u32>, opacity: f32 },
}

#[derive(Clone, Debug)]
struct Item {
    id: u32,
    area: String,
    /// left, right, top, bottom (metres from the sheet's bottom left).
    rect: [f32; 4],
    z: i32,
    kind: Kind,
}

struct Template {
    /// (area name, board token).
    boards: Vec<(String, String)>,
    items: Vec<Item>,
    stand: Option<String>,
}

struct Board {
    width: f32,
    height: f32,
    /// The panel's `sign_board_model` token, where the board brings its own panel.
    model: Option<String>,
    items: Vec<Item>,
}

struct Atlas {
    material: String,
    /// left, right, bottom, top in pixels (top is the smaller number).
    coords: Vec<[f32; 4]>,
    size: [f32; 2],
}

struct Frame {
    material: String,
    border: [f32; 2],
    /// corner, horizontal, vertical, centre: left, right, bottom, top in pixels.
    tiles: [[f32; 4]; 4],
    size: [f32; 2],
}

struct Glyph {
    /// x, y, width, height on the page (pixels).
    atlas: [f32; 4],
    plane: [f32; 2],
    advance: f32,
    page: usize,
}

struct Font {
    /// (material, width, height) of each page.
    pages: Vec<(String, f32, f32)>,
    /// Height of the line box in page pixels (`vert_span` over the page scale).
    span: f32,
    glyphs: HashMap<u32, Glyph>,
}

/// An area locator of a sign model.
#[derive(Clone)]
struct Area {
    position: Vec3,
    rotation: Quat,
    scale: f32,
    /// Width and height from its hookup (`sign_editable_area`), metres.
    size: Option<[f32; 2]>,
}

type Memo<T> = Mutex<HashMap<String, Option<Arc<T>>>>;

/// The sign definitions of the mounted game, read on first use and kept.
struct Db {
    templates: BTreeMap<String, Unit>,
    boards: BTreeMap<String, Unit>,
    /// `def/world/sign_stand*.sii` and `sign_board_model*.sii`.
    stands: BTreeMap<String, Unit>,
    board_models: BTreeMap<String, Unit>,
    /// Lower-case state code to (petrol, diesel) dollars per litre, from `def/country.sii`.
    fuel: HashMap<String, (f32, f32)>,
    area_sizes: HashMap<String, [f32; 2]>,
    template: Memo<Template>,
    board: Memo<Board>,
    atlas: Memo<Atlas>,
    frame: Memo<Frame>,
    font: Memo<Font>,
    areas: Memo<HashMap<String, Area>>,
}

fn db(vfs: &Vfs) -> &'static Db {
    static DB: OnceLock<Db> = OnceLock::new();
    DB.get_or_init(|| {
        let area_sizes = wts_formats::defs::units(vfs, "unit/hookup/sign_area.sii")
            .iter()
            .filter_map(|u| Some((u.name.clone(), [num(u.get("width")?)?, num(u.get("height")?)?])))
            .collect();
        Db {
            templates: wts_formats::defs::definitions(vfs, "def/sign", "templates"),
            boards: wts_formats::defs::definitions(vfs, "def/sign", "boards"),
            stands: wts_formats::defs::definitions(vfs, "def/world", "sign_stand"),
            board_models: wts_formats::defs::definitions(vfs, "def/world", "sign_board_model"),
            fuel: wts_formats::defs::units(vfs, "def/country.sii")
                .iter()
                .filter_map(|u| Some((u.get("country_code")?.to_ascii_lowercase(), (num(u.get("petrol_price")?)?, num(u.get("fuel_price")?)?))))
                .collect(),
            area_sizes,
            template: Mutex::default(),
            board: Mutex::default(),
            atlas: Mutex::default(),
            frame: Mutex::default(),
            font: Mutex::default(),
            areas: Mutex::default(),
        }
    })
}

fn memo<T>(m: &Memo<T>, key: &str, make: impl FnOnce() -> Option<T>) -> Option<Arc<T>> {
    if let Some(hit) = m.lock().unwrap().get(key) {
        return hit.clone();
    }
    let made = make().map(Arc::new);
    m.lock().unwrap().entry(key.to_string()).or_insert(made).clone()
}

/// A number of a definition file: decimal, or `&` and the eight hex digits of the float's bits.
fn num(text: &str) -> Option<f32> {
    let t = text.trim();
    match t.strip_prefix('&') {
        Some(hex) => u32::from_str_radix(hex, 16).ok().map(f32::from_bits),
        None => t.parse().ok(),
    }
}

fn color(text: Option<&str>) -> Option<u32> {
    text.and_then(|t| t.trim().parse::<u32>().ok())
}

fn align(text: Option<&str>) -> u8 {
    match text.map(str::trim) {
        Some("left" | "top") => 1,
        Some("right" | "bottom") => 3,
        _ => 2,
    }
}

fn items_of(units: &[Unit]) -> Vec<Item> {
    units
        .iter()
        .filter_map(|u| {
            let f = |k: &str, d: f32| u.get(k).and_then(num).unwrap_or(d);
            let kind = match u.kind.as_str() {
                "sign_template_text" => Kind::Text {
                    text: u.get("text").unwrap_or("").to_string(),
                    font: u.get("font_face").unwrap_or("").to_string(),
                    size: f("font_size", 0.3),
                    halign: align(u.get("text_halign")),
                    valign: align(u.get("text_valign")),
                    color: color(u.get("font_color")),
                    opacity: f("font_opacity", 1.0),
                    line_spacing: f("line_spacing", 0.2),
                    letter_spacing: f("letter_spacing", 0.0),
                },
                "sign_template_image" => Kind::Image {
                    atlas: u.get("atlas_path").unwrap_or("").to_string(),
                    index: u.get("image_idx").and_then(|v| v.trim().parse().ok()).unwrap_or(0),
                    color: color(u.get("color")),
                    opacity: f("opacity", 1.0),
                    hflip: u.get("hflip") == Some("true"),
                    vflip: u.get("vflip") == Some("true"),
                },
                "sign_template_frame" => Kind::Frame { path: u.get("frame_path").unwrap_or("").to_string(), color: color(u.get("color")), opacity: f("opacity", 1.0) },
                _ => return None,
            };
            Some(Item {
                id: u.get("id").and_then(|v| v.trim().parse().ok()).unwrap_or(0),
                area: u.get("area_name").unwrap_or("").to_string(),
                rect: [f("coords_l", 0.0), f("coords_r", 0.0), f("coords_t", 0.0), f("coords_b", 0.0)],
                z: u.get("z_order").and_then(|v| v.trim().parse().ok()).unwrap_or(0),
                kind,
            })
        })
        .collect()
}

fn short(name: &str) -> &str {
    name.split_once('.').map_or(name, |p| p.1)
}

fn template(vfs: &Vfs, d: &Db, name: &str) -> Option<Arc<Template>> {
    memo(&d.template, name, || {
        let path = d.templates.get(short(name))?.get("path")?;
        let units = wts_formats::defs::units(vfs, path);
        let head = units.iter().find(|u| u.kind == "sign_template")?;
        let boards = units
            .iter()
            .filter(|u| u.kind == "sign_template_board_binding")
            .filter_map(|u| Some((u.get("area_name")?.to_string(), short(u.get("linked_board")?).to_string())))
            .collect();
        let stand = head.get("stand_model_name").filter(|s| !s.is_empty() && *s != "null").map(str::to_string);
        Some(Template { boards, items: items_of(&units), stand })
    })
}

fn board(vfs: &Vfs, d: &Db, token: &str) -> Option<Arc<Board>> {
    memo(&d.board, token, || {
        let units = wts_formats::defs::units(vfs, d.boards.get(token)?.get("path")?);
        let head = units.iter().find(|u| u.kind == "sign_board_template")?;
        let model = head.get("model_name").filter(|s| !s.is_empty() && *s != "null").map(str::to_string);
        Some(Board { width: num(head.get("width")?)?, height: num(head.get("height")?)?, model, items: items_of(&units) })
    })
}

/// Width and height of a material's base texture in pixels.
fn texture_size(vfs: &Vfs, mat: &str) -> Option<[f32; 2]> {
    let m = wts_formats::material::Material::load(vfs, mat).ok()?;
    let t = vfs.texture(m.base_texture()?, u32::MAX).ok()?;
    Some([t.width as f32, t.height as f32])
}

/// `(a, b, c, d)` of a definition file.
fn tuple4(text: &str) -> Option<[f32; 4]> {
    let v: Vec<f32> = text.trim().trim_matches(|c| c == '(' || c == ')').split(',').filter_map(num).collect();
    v.try_into().ok()
}

fn atlas(vfs: &Vfs, d: &Db, path: &str) -> Option<Arc<Atlas>> {
    memo(&d.atlas, path, || {
        let units = wts_formats::defs::units(vfs, path);
        let u = units.iter().find(|u| u.kind == "image_atlas")?;
        let material = u.get("material_path")?.to_string();
        // The first value under an array key is its count.
        let coords = u.all("images_coords").filter_map(tuple4).collect();
        let size = texture_size(vfs, &material)?;
        Some(Atlas { material, coords, size })
    })
}

fn frame(vfs: &Vfs, d: &Db, path: &str) -> Option<Arc<Frame>> {
    memo(&d.frame, path, || {
        let units = wts_formats::defs::units(vfs, path);
        let u = units.iter().find(|u| u.kind == "sign_frame_template")?;
        let material = u.get("material")?.to_string();
        let f = |k: String| u.get(&k).and_then(num).unwrap_or(0.0);
        let tile = |n: &str| [f(format!("{n}_coords_l")), f(format!("{n}_coords_r")), f(format!("{n}_coords_b")), f(format!("{n}_coords_t"))];
        let size = texture_size(vfs, &material)?;
        Some(Frame { border: [f("border_width".into()), f("border_height".into())], tiles: [tile("corner"), tile("horizontal"), tile("vertical"), tile("center")], material, size })
    })
}

/// Reads a `.font`: `vert_span`, `image:` lines (material, width, height, scale x, scale y,
/// padding) and glyph lines (`xHEX, atlas x, atlas y, width, height, plane x, plane y,
/// advance, image`), as the comment header of the game's own font files lays out. Every
/// glyph column is in page pixels; `vert_span` is in reference pixels (page pixels times
/// the page scale): the largest `plane y + height` times the scale equals it in the files.
fn font(vfs: &Vfs, d: &Db, path: &str) -> Option<Arc<Font>> {
    memo(&d.font, path, || {
        let text = String::from_utf8_lossy(&vfs.read(path).ok()?).into_owned();
        let mut out = Font { pages: Vec::new(), span: 0.0, glyphs: HashMap::new() };
        let (mut span, mut scale) = (0.0f32, 1.0f32);
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if let Some(v) = line.strip_prefix("vert_span:") {
                span = v.trim().parse().unwrap_or(0.0);
            } else if let Some(v) = line.strip_prefix("image:") {
                let p: Vec<&str> = v.split(',').map(str::trim).collect();
                let n = |i: usize| p.get(i).and_then(|x| x.parse::<f32>().ok());
                out.pages.push((p.first()?.to_string(), n(1)?, n(2)?));
                scale = n(4).filter(|s| *s > 0.0).unwrap_or(1.0);
            } else if let Some(v) = line.strip_prefix('x') {
                let p: Vec<&str> = v.split(',').map(str::trim).collect();
                let Some(code) = p.first().and_then(|c| u32::from_str_radix(c, 16).ok()) else { continue };
                let n: Vec<f32> = p.iter().skip(1).filter_map(|x| x.parse().ok()).collect();
                if n.len() >= 8 {
                    out.glyphs.insert(code, Glyph { atlas: [n[0], n[1], n[2], n[3]], plane: [n[4], n[5]], advance: n[6], page: n[7] as usize });
                }
            }
        }
        out.span = span / scale;
        (out.span > 0.0 && !out.pages.is_empty()).then_some(out)
    })
}

fn areas(vfs: &Vfs, d: &Db, pmd: &str) -> Option<Arc<HashMap<String, Area>>> {
    memo(&d.areas, pmd, || {
        let pmg = format!("{}.pmg", pmd.trim_start_matches('/').trim_end_matches(".pmd"));
        let bytes = vfs.read(&pmg).ok()?;
        let locators = wts_formats::locator::parse(&bytes).ok()?;
        let hookups = wts_formats::locator::hookups(&bytes).unwrap_or_default();
        Some(
            locators
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let hookup = hookups.get(i).cloned().flatten();
                    let size = hookup.as_deref().and_then(|h| d.area_sizes.get(h.split('#').next().unwrap_or(h)).copied().or_else(|| size_in_name(h)));
                    (l.name.clone(), Area { position: Vec3::from_array(l.position), rotation: Quat::from_array(l.rotation).normalize(), scale: l.scale, size })
                })
                .collect(),
        )
    })
}

/// `sign.390x150.reflective` names its size in centimetres.
fn size_in_name(hookup: &str) -> Option<[f32; 2]> {
    hookup.split('.').find_map(|p| {
        let (w, h) = p.split_once('x')?;
        Some([w.parse::<f32>().ok()? / 100.0, h.parse::<f32>().ok()? / 100.0])
    })
}

/// A material name with the colour (stored blue high, red low) as its `#rrggbb` suffix.
fn tinted(material: &str, color: Option<u32>) -> String {
    match color {
        Some(c) if c & 0xff_ffff != 0xff_ffff => format!("{material}#{:02x}{:02x}{:02x}", c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff),
        _ => material.to_string(),
    }
}

/// Item overrides (text 0-8, image 0-5, frame 0-2) are off: their numbering comes from the kinds of values the map stores, not
/// from code, and the alignment values 1/2/3 are unread (roads-complete A3-14, RUN A3-SIGN). The template's own values stand.
const ITEM_OVERRIDES: bool = false;

/// Applies the map item's overrides of one item. The numbers, by item kind (docs/signs.md):
/// text 0 text, 1 font, 2 size, 3 colour, 4 opacity, 5 horizontal align, 6 vertical align,
/// 7 line spacing, 8 letter spacing; image 0 atlas, 1 image number, 2 colour, 3 opacity,
/// 4 mirrored, 5 upside down; frame 0 frame, 1 colour, 2 opacity.
fn apply(item: &mut Item, sign: &Sign, area: &str, problems: &mut Vec<String>) {
    if !ITEM_OVERRIDES {
        return;
    }
    for o in sign.overrides.iter().filter(|o| o.id == item.id && o.area_name.to_string() == area) {
        for a in &o.attributes {
            let ok = match (&mut item.kind, a.index, &a.value) {
                (Kind::Text { text, .. }, 0, SignValue::Text(v)) => set(text, v.to_string_lossy().into_owned()),
                (Kind::Text { font, .. }, 1, SignValue::Text(v)) => set(font, v.to_string_lossy().into_owned()),
                (Kind::Text { size, .. }, 2, SignValue::Float(v)) => set(size, *v),
                (Kind::Text { color, .. }, 3, SignValue::Uint(v)) => set(color, Some(*v)),
                (Kind::Text { opacity, .. }, 4, SignValue::Float(v)) => set(opacity, *v),
                (Kind::Text { halign, .. }, 5, SignValue::Int(v)) => set(halign, (*v).clamp(1, 3) as u8),
                (Kind::Text { valign, .. }, 6, SignValue::Int(v)) => set(valign, (*v).clamp(1, 3) as u8),
                (Kind::Text { line_spacing, .. }, 7, SignValue::Float(v)) => set(line_spacing, *v),
                (Kind::Text { letter_spacing, .. }, 8, SignValue::Float(v)) => set(letter_spacing, *v),
                (Kind::Image { atlas, .. }, 0, SignValue::Text(v)) => set(atlas, v.to_string_lossy().into_owned()),
                (Kind::Image { index, .. }, 1, SignValue::Uint(v)) => set(index, *v),
                (Kind::Image { color, .. }, 2, SignValue::Uint(v)) => set(color, Some(*v)),
                (Kind::Image { opacity, .. }, 3, SignValue::Float(v)) => set(opacity, *v),
                (Kind::Image { hflip, .. }, 4, SignValue::Byte(v)) => set(hflip, *v != 0),
                (Kind::Image { vflip, .. }, 5, SignValue::Byte(v)) => set(vflip, *v != 0),
                (Kind::Frame { path, .. }, 0, SignValue::Text(v)) => set(path, v.to_string_lossy().into_owned()),
                (Kind::Frame { color, .. }, 1, SignValue::Uint(v)) => set(color, Some(*v)),
                (Kind::Frame { opacity, .. }, 1 | 2, SignValue::Float(v)) => set(opacity, *v),
                _ => false,
            };
            if !ok {
                problems.push(format!("override {} of item {} ({}) not understood: {:?}", a.index, item.id, kind_name(&item.kind), a.value));
            }
        }
    }
}

fn set<T>(slot: &mut T, v: T) -> bool {
    *slot = v;
    true
}

fn kind_name(k: &Kind) -> &'static str {
    match k {
        Kind::Text { .. } => "text",
        Kind::Image { .. } => "image",
        Kind::Frame { .. } => "frame",
    }
}

/// Where a sheet lies in the model: its bottom left corner, the reader's right and up, and the way to the reader.
struct Sheet {
    origin: Vec3,
    right: Vec3,
    up: Vec3,
    out: Vec3,
    scale: f32,
}

impl Sheet {
    /// The area's locator is the sheet's centre. A reader in front of the sign looks along the
    /// locator's +Z, so the sheet's right is the locator's -X (seen on the stock models: the
    /// locator sits on the printed side of the panel, turned half around the vertical).
    fn new(a: &Area, w: f32, h: f32) -> Self {
        let (right, up, out) = (a.rotation * Vec3::NEG_X, a.rotation * Vec3::Y, a.rotation * Vec3::NEG_Z);
        Sheet { origin: a.position - right * (0.5 * w * a.scale) - up * (0.5 * h * a.scale), right, up, out, scale: a.scale }
    }

    fn quad(&self, material: String, l: f32, r: f32, b: f32, t: f32, z: i32, uv: [f32; 4]) -> Quad {
        let p = |x: f32, y: f32| self.origin + (self.right * x + self.up * y) * self.scale + self.out * (z.max(0) as f32 * LAYER);
        let [ul, ur, vb, vt] = uv;
        Quad { material, corners: [p(l, b), p(r, b), p(r, t), p(l, t)], uvs: [[ul, vb], [ur, vb], [ur, vt], [ul, vt]], normal: self.out }
    }
}

fn emit(vfs: &Vfs, d: &Db, item: &Item, sheet: &Sheet, out: &mut Resolved) {
    let [l, r, t, b] = item.rect;
    let before = out.quads.len();
    match &item.kind {
        Kind::Image { atlas: path, index, color, opacity, hflip, vflip } => {
            if *opacity < 0.5 {
                return;
            }
            out.wanted += 1;
            let Some(a) = atlas(vfs, d, path) else {
                out.problems.push(format!("atlas {path} does not load"));
                return;
            };
            let Some(c) = a.coords.get(*index as usize) else {
                out.problems.push(format!("atlas {path} has no image {index}"));
                return;
            };
            let (mut u0, mut u1, mut v0, mut v1) = (c[0] / a.size[0], c[1] / a.size[0], c[2] / a.size[1], c[3] / a.size[1]);
            if *hflip {
                std::mem::swap(&mut u0, &mut u1);
            }
            if *vflip {
                std::mem::swap(&mut v0, &mut v1);
            }
            out.quads.push(sheet.quad(tinted(&a.material, *color), l, r, b, t, item.z, [u0, u1, v0, v1]));
        }
        Kind::Frame { path, color, opacity } => {
            if *opacity < 0.5 {
                return;
            }
            out.wanted += 1;
            let Some(f) = frame(vfs, d, path) else {
                out.problems.push(format!("frame {path} does not load"));
                return;
            };
            let mat = tinted(&f.material, *color);
            let (bw, bh) = (f.border[0].min((r - l) * 0.5), f.border[1].min((t - b) * 0.5));
            let uv = |tile: [f32; 4], fu: bool, fv: bool| {
                let (mut u0, mut u1, mut v0, mut v1) = (tile[0] / f.size[0], tile[1] / f.size[0], tile[2] / f.size[1], tile[3] / f.size[1]);
                if fu {
                    std::mem::swap(&mut u0, &mut u1);
                }
                if fv {
                    std::mem::swap(&mut v0, &mut v1);
                }
                [u0, u1, v0, v1]
            };
            let [corner, horizontal, vertical, centre] = f.tiles;
            let xs = [l, l + bw, r - bw, r];
            let ys = [b, b + bh, t - bh, t];
            // The corner tile is the top left one; the others are its mirror images.
            for (ix, iy) in [(0, 2), (2, 2), (0, 0), (2, 0)] {
                out.quads.push(sheet.quad(mat.clone(), xs[ix], xs[ix + 1], ys[iy], ys[iy + 1], item.z, uv(corner, ix == 2, iy == 0)));
            }
            if xs[2] > xs[1] {
                out.quads.push(sheet.quad(mat.clone(), xs[1], xs[2], ys[2], ys[3], item.z, uv(horizontal, false, false)));
                out.quads.push(sheet.quad(mat.clone(), xs[1], xs[2], ys[0], ys[1], item.z, uv(horizontal, false, true)));
            }
            if ys[2] > ys[1] {
                out.quads.push(sheet.quad(mat.clone(), xs[0], xs[1], ys[1], ys[2], item.z, uv(vertical, false, false)));
                out.quads.push(sheet.quad(mat.clone(), xs[2], xs[3], ys[1], ys[2], item.z, uv(vertical, true, false)));
            }
            if xs[2] > xs[1] && ys[2] > ys[1] {
                out.quads.push(sheet.quad(mat, xs[1], xs[2], ys[1], ys[2], item.z, uv(centre, false, false)));
            }
        }
        Kind::Text { text, font: path, size, halign, valign, color, opacity, line_spacing, letter_spacing } => {
            if *opacity < 0.5 || text.trim().is_empty() {
                return;
            }
            out.wanted += 1;
            let Some(f) = font(vfs, d, path) else {
                out.problems.push(format!("font {path} does not load"));
                return;
            };
            // The line box (`vert_span`) is `font_size` metres tall.
            let m = size / f.span;
            // `@@name@@` is filled in by the running game. Fuel prices we can fill in too.
            let filled;
            let text = if text.contains("@@") {
                match fuel_price(d, text) {
                    Some(p) => {
                        filled = p;
                        &filled
                    }
                    None => {
                        out.problems.push(format!("text {text:?} is filled in by the game at run time"));
                        return;
                    }
                }
            } else {
                text
            };
            let (lines, missing) = marked_up(text, &f);
            let step = size * (1.0 + line_spacing);
            let block = size + step * (lines.len() as f32 - 1.0);
            let top = match valign {
                1 => t,
                3 => b + block,
                _ => 0.5 * (t + b) + 0.5 * block,
            };
            for (n, line) in lines.iter().enumerate() {
                let width: f32 = line.iter().map(|(g, _, k)| (g.advance * m + letter_spacing) * k).sum();
                let mut pen = match halign {
                    1 => l,
                    3 => r - width,
                    _ => 0.5 * (l + r) - 0.5 * width,
                };
                let line_top = top - step * n as f32;
                for (g, shift, k) in line {
                    let [ax, ay, aw, ah] = g.atlas;
                    if aw > 0.0 && ah > 0.0 {
                        let Some((mat, pw, ph)) = f.pages.get(g.page) else { continue };
                        let e = GLYPH_MARGIN;
                        let (x0, y1) = (pen + (g.plane[0] - e) * m * k, line_top - (shift + (g.plane[1] - e) * k) * m);
                        let (x1, y0) = (x0 + (aw + 2.0 * e) * m * k, y1 - (ah + 2.0 * e) * m * k);
                        let uv = [(ax - e) / pw, (ax + aw + e) / pw, (ay + ah + e) / ph, (ay - e) / ph];
                        // Text lies half a layer over an image or frame of its own layer.
                        let mut q = sheet.quad(tinted(mat, *color), x0, x1, y0, y1, item.z, uv);
                        for c in &mut q.corners {
                            *c += sheet.out * (0.5 * LAYER);
                        }
                        out.quads.push(q);
                    }
                    pen += (g.advance * m + letter_spacing) * k;
                }
            }
            if missing > 0 {
                out.problems.push(format!("font {path} lacks {missing} characters of {text:?}"));
            }
        }
    }
    if out.quads.len() > before {
        out.drawn += 1;
    }
}

/// US gallon in litres.
const GALLON: f64 = 3.785_411_8;
/// Plus and premium, as multiples of the state's regular price. Fitted on stock boards in
/// three states (2026-12-06, `docs/signs.md`): any plus factor from 1.0928 to 1.0941 and any
/// premium factor from 1.2137 to 1.2151 gives the cents read there.
const PLUS: f64 = 1.093;
const PREMIUM: f64 = 1.214;

/// The price a gas station board shows for `@@fp_<state>_<grade>@@`: dollars per gallon.
/// The state's `country_data` holds `petrol_price` (regular) and `fuel_price` (diesel) per
/// litre. The comments in those files give each as a gallon price to a tenth of a cent and,
/// in brackets, the nearest price that ends in nine tenths (8.212 [8.209], 6.234 [6.239]);
/// the board shows the bracket price without its last digit. Checked on stock boards with
/// California, Colorado and Arizona prices. No definition holds the two middle grades:
/// they follow regular by the fitted factors above.
fn fuel_price(d: &Db, text: &str) -> Option<String> {
    let mut p = text.trim().strip_prefix("@@fp_")?.strip_suffix("@@")?.split('_');
    let (petrol, diesel) = *d.fuel.get(p.next()?)?;
    let litre = match p.next()? {
        "regular" => f64::from(petrol),
        "plus" => f64::from(petrol) * PLUS,
        "premium" => f64::from(petrol) * PREMIUM,
        "diesel" => f64::from(diesel),
        _ => return None,
    };
    Some(shown_price(litre * GALLON))
}

/// A gallon price as the board shows it (see [`fuel_price`]).
fn shown_price(gallon: f64) -> String {
    let tenths = (gallon * 1000.0).round();
    format!("{:.2}", ((tenths - 4.0) / 10.0).floor() / 100.0)
}

/// Splits sign text into lines of glyphs, each with its shift down from the line top (page
/// pixels) and its scale. The stock texts use three tags: `<br>` starts a line;
/// `<sub scale=S>` shrinks what it holds by S and keeps it on the baseline (the small capitals
/// of `N<sub scale=0.8>ORTH</sub>`); `<sup scale=S>` shrinks and keeps the capital tops level.
/// Tags nest. Other tags are dropped. Also returns how many characters the font lacks.
fn marked_up<'f>(text: &str, f: &'f Font) -> (Vec<Vec<(&'f Glyph, f32, f32)>>, usize) {
    // Capital top and baseline, from a flat capital.
    let (cap_top, baseline) = ['H', 'E', 'M', '0'].iter().find_map(|c| f.glyphs.get(&(*c as u32))).map_or((0.0, f.span * 0.72), |g| (g.plane[1], g.plane[1] + g.atlas[3]));
    let mut lines = vec![Vec::new()];
    // (shift, scale) of each open tag; a glyph row at y draws at shift + scale * y.
    let mut stack = vec![(0.0f32, 1.0f32)];
    let mut missing = 0;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && let Some(end) = rest.find('>')
        {
            let tag = rest[1..end].trim().to_ascii_lowercase();
            rest = &rest[end + 1..];
            let (shift, scale) = *stack.last().unwrap();
            let s = tag.split_once("scale=").and_then(|(_, v)| v.trim().parse::<f32>().ok()).unwrap_or(0.7);
            if tag == "br" || tag == "br/" {
                lines.push(Vec::new());
            } else if tag.starts_with("sub") {
                stack.push((shift + scale * baseline * (1.0 - s), scale * s));
            } else if tag.starts_with("sup") {
                stack.push((shift + scale * cap_top * (1.0 - s), scale * s));
            } else if (tag == "/sub" || tag == "/sup") && stack.len() > 1 {
                stack.pop();
            }
            continue;
        }
        rest = &rest[c.len_utf8()..];
        if c == '\r' {
            continue;
        }
        if c == '\n' {
            lines.push(Vec::new());
            continue;
        }
        let (shift, scale) = *stack.last().unwrap();
        match f.glyphs.get(&(c as u32)) {
            Some(g) => lines.last_mut().unwrap().push((g, shift, scale)),
            None => missing += 1,
        }
    }
    (lines, missing)
}

/// The boards of one sign item whose model is `pmd`.
pub fn resolve(vfs: &Vfs, sign: &Sign, pmd: &str) -> Resolved {
    let mut out = Resolved::default();
    let name = sign.override_template.to_string_lossy();
    if name.is_empty() {
        return out;
    }
    out.templated = true;
    let d = db(vfs);
    let Some(t) = template(vfs, d, &name) else {
        out.problems.push(format!("template {name} does not load"));
        return out;
    };
    // The stand: the template's, or the one the map item names (the override with no item,
    // number 1, a token; decoded tokens are stand names such as `2k07g`). Token zero is no
    // stand: the stock map has it on boards that hang on another sign's post.
    let stand = sign
        .overrides
        .iter()
        .filter(|o| o.id == u32::MAX)
        .flat_map(|o| &o.attributes)
        .find_map(|a| match (a.index, &a.value) {
            (1, SignValue::Ulong(t)) => Some((*t != 0).then(|| wts_formats::token_text(*t))),
            _ => None,
        })
        .unwrap_or_else(|| t.stand.clone());
    let placed = |u: &Unit, position: Vec3, rotation: Quat| {
        let mass = u.get("mass").and_then(|m| m.trim().parse::<f32>().ok()).unwrap_or(0.0);
        Some(Placed { pmd: u.get("model_desc")?.to_string(), look: u.get("look_name").unwrap_or("").to_string(), variant: u.get("variant_name").unwrap_or("").to_string(), position, rotation, mass })
    };
    if let Some(s) = stand {
        match d.stands.get(&s).and_then(|u| placed(u, Vec3::ZERO, Quat::IDENTITY)) {
            Some(p) => out.models.push(p),
            None => out.problems.push(format!("stand {s} is not defined")),
        }
    }
    let Some(model_areas) = areas(vfs, d, pmd) else {
        out.problems.push(format!("no locators in {pmd}"));
        return out;
    };
    // Boards bound to areas; the map item may put another board on an area.
    for (area_name, token) in &t.boards {
        let swapped = sign.board_overrides.0.iter().flatten().find(|o| o.area_name.to_string() == *area_name).and_then(|o| o.board).map(|b| b.to_string());
        let token = swapped.as_deref().unwrap_or(token);
        let Some(b) = board(vfs, d, token) else {
            out.problems.push(format!("board {token} does not load"));
            continue;
        };
        let Some(a) = model_areas.get(area_name) else {
            out.problems.push(format!("model {pmd} has no area {area_name}"));
            continue;
        };
        // A board with its own panel: the panel model stands on the area.
        let on = a.clone();
        if let Some(token) = &b.model {
            match d.board_models.get(token).and_then(|u| placed(u, a.position, a.rotation)) {
                Some(p) => {
                    // The sheet stays on the binding area: the panel area pick (size within 0.02 m, else `board1`) is unread (A3-14).
                    out.models.push(p);
                }
                None => out.problems.push(format!("board model {token} is not defined")),
            }
        }
        let a = &on;
        let sheet = Sheet::new(a, b.width, b.height);
        for item in &b.items {
            let mut item = item.clone();
            apply(&mut item, sign, area_name, &mut out.problems);
            emit(vfs, d, &item, &sheet, &mut out);
        }
    }
    // Items put straight on an area of the model.
    for item in &t.items {
        let Some(a) = model_areas.get(&item.area) else {
            out.problems.push(format!("model {pmd} has no area {}", item.area));
            continue;
        };
        let Some([w, h]) = a.size else {
            out.problems.push(format!("area {} of {pmd} has no size", item.area));
            continue;
        };
        let sheet = Sheet::new(a, w, h);
        let mut item = item.clone();
        let area = item.area.clone();
        apply(&mut item, sign, &area, &mut out.problems);
        emit(vfs, d, &item, &sheet, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_font() -> Font {
        let mut glyphs = HashMap::new();
        for c in ['H', 'N', 'O', 'x'] {
            glyphs.insert(c as u32, Glyph { atlas: [0.0, 0.0, 20.0, 30.0], plane: [1.0, 5.0], advance: 24.0, page: 0 });
        }
        Font { pages: vec![("/f_0.mat".into(), 256.0, 256.0)], span: 50.0, glyphs }
    }

    #[test]
    fn numbers_come_as_decimals_or_float_bits() {
        assert_eq!(num("0.3"), Some(0.3));
        assert_eq!(num("&3f800000"), Some(1.0));
        assert_eq!(num("&40500000"), Some(3.25));
        assert_eq!(num("nil"), None);
        assert_eq!(tuple4("(0, 128, 512, 384)"), Some([0.0, 128.0, 512.0, 384.0]));
        assert_eq!(tuple4("32"), None);
    }

    #[test]
    fn colour_is_stored_blue_high() {
        assert_eq!(tinted("/a.mat", Some(0x00ccff)), "/a.mat#ffcc00");
        assert_eq!(tinted("/a.mat", Some(0xffffff)), "/a.mat");
        assert_eq!(tinted("/a.mat", None), "/a.mat");
    }

    /// Prices read off stock totems on 2026-12-06 (California, Colorado, Arizona): regular,
    /// plus, premium from `petrol_price`, diesel from `fuel_price`.
    #[test]
    fn fuel_prices_match_the_stock_boards() {
        for (petrol, diesel, want) in [(1.58979f32, 2.16938f32, ["6.01", "6.57", "7.30", "8.20"]), (1.13726, 1.55043, ["4.30", "4.70", "5.22", "5.86"]), (1.20964, 1.64685, ["4.57", "5.00", "5.55", "6.23"])] {
            let got = [f64::from(petrol), f64::from(petrol) * PLUS, f64::from(petrol) * PREMIUM, f64::from(diesel)].map(|l| shown_price(l * GALLON));
            assert_eq!(got, want);
        }
    }

    #[test]
    fn area_size_from_hookup_name() {
        assert_eq!(size_in_name("sign.390x150.reflective"), Some([3.9, 1.5]));
        assert_eq!(size_in_name("sign.flare"), None);
    }

    #[test]
    fn small_capitals_stay_on_the_baseline_and_sup_keeps_the_tops() {
        let f = test_font();
        let (lines, missing) = marked_up("N<sub scale=0.5>O</sub><sup scale=0.5>x</sup>?<br>H\r", &f);
        assert_eq!(missing, 1);
        assert_eq!(lines.len(), 2);
        let row = &lines[0];
        assert_eq!((row[0].1, row[0].2), (0.0, 1.0));
        // Baseline is at 35: a half-size glyph's bottom (shift + 0.5 * 35) stays there.
        assert_eq!(row[1].2, 0.5);
        assert!((row[1].1 + 0.5 * 35.0 - 35.0).abs() < 1e-4);
        // Capital top is at 5: a half-size sup glyph's top stays there.
        assert!((row[2].1 + 0.5 * 5.0 - 5.0).abs() < 1e-4);
        assert_eq!(lines[1].len(), 1);
    }
}
