//! The game's own UI data, read from the player's install at run time and
//! drawn with `wts_render::Overlay`: fonts, icon materials, colors, text
//! templates and layout scripts. `docs/ui.md` lists where each piece lives.
//!
//! What is here:
//! - [`Assets`]: the color table (`/locale/ui_colors.sui`), the text templates
//!   (`/ui/template/text*.sii`), materials (`.mat` to texture to an overlay
//!   atlas) and fonts (`.font`), each loaded once at start-up.
//! - [`Markup`]: one markup string compiled to a list of steps. Drawing it
//!   with [`Assets::draw`] allocates nothing.
//! - [`Script`]: the units of one layout script (`/ui/*.sii`) with their
//!   rectangles in the 1440 x 900 design space.
//!
//! Sources (public): the SCS modding wiki for the SII unit syntax; the header
//! comments of the game's `.font` files for the glyph table; the markup tags
//! are read from the game's own template and layout text files. The shader
//! for the signed-distance-field textures is our own.

pub mod adviser;
pub mod adviser_parity;
pub mod driven;
pub mod map;
pub mod map_icons;
pub mod shields;
pub mod route;
pub mod route_arrows;
pub mod screen;
pub mod menu_controls;
pub mod menu_faces;
pub mod garage_cities;
pub mod menu_background;
pub mod menu_hq;
pub mod menu_intro;
pub mod menu_form_bar;
pub mod menu_main;
pub mod menu_mod_deps;
pub mod launchpad_widgets;
pub mod menu_mods;
pub mod front_end;
pub mod menu_pause;
pub mod menu_results;
pub mod menu_desktop;
pub mod desktop_rules;
pub mod desktop_topbar; // desktop top bar (desktop-jobs-complete.md R6)
pub mod system_menu; // the desktop System rows (menus-and-autosave.md 3)
pub mod menu_quick_job;
#[cfg(test)]
mod menu_quick_job_tables;
pub mod quick_job_rows; // Quick Job row line 2 states and line 3 Expected (R22)
pub mod menu_branding;
pub mod menu_garage_intro;
pub mod results_shot;
pub mod menu_profile;
pub mod menu_career;
pub mod msgbox;
pub mod profile_rules;
pub mod menu_load;
pub mod menu_options;
pub mod settings_store;
pub mod options_gfx; // options-complete graphics value maps, presets, apply order
pub mod options_values; // options-complete gameplay, audio, online, controller conversions
pub mod options_controls; // options-complete Controls tab: axes, change handler, key conflict, FFB data and effect inputs, Steam Input row
pub mod options_apply; // options-complete batch 5: saved options handed to `ots play` at start
pub mod status;

use std::collections::HashMap;

use anyhow::{Context, Result};
use wts_formats::sii::Unit;
use wts_formats::texture::Format;
use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::{AtlasId, Overlay, TexKind};

/// Height of the design space every layout script is written in.
pub const DESIGN_HEIGHT: f32 = 900.0;
/// Its width.
pub const DESIGN_WIDTH: f32 = 1440.0;

/// A material as the overlay draws it.
#[derive(Debug, Clone, Copy)]
pub struct Img {
    /// One atlas per layer: a color picture has one; a distance-field
    /// material has one per channel that carries a shape.
    pub layers: [Option<(AtlasId, [u8; 4])>; 2],
    /// Size in design units when the markup gives none.
    pub natural: [f32; 2],
    /// Size in texels (what `pN` crops count in).
    pub texels: [f32; 2],
    pub sdf: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct Glyph {
    atlas: Option<AtlasId>,
    uv: [f32; 4],
    /// Quad offset from the pen and its size, font units.
    off: [f32; 2],
    size: [f32; 2],
    advance: f32,
    /// Quad bottom without the distance-field padding, font units below the pen (0 for an empty glyph).
    bottom: f32,
}

/// One `.font`: printable ASCII only (the overlay's text is ASCII).
pub struct Font {
    glyphs: Box<[Glyph; 96]>,
    /// Lowest to highest pixel of any glyph, font units: the line's height.
    pub vert_span: f32,
    /// Highest pixel of any glyph above the base line, font units: how far a line break moves down.
    pub ascent: f32,
    /// The font's own `default_scale`.
    pub scale: f32,
}

impl Font {
    fn glyph(&self, c: char) -> &Glyph {
        let i = if (' '..='~').contains(&c) { c as usize - 32 } else { '?' as usize - 32 };
        &self.glyphs[i]
    }

    /// A font with only the given quad bottoms (unit tests).
    #[cfg(test)]
    pub fn for_test(vert_span: f32, scale: f32, bottoms: &[(char, f32)]) -> Font {
        let mut glyphs = Box::new([Glyph::default(); 96]);
        for (c, b) in bottoms {
            glyphs[*c as usize - 32].bottom = *b;
        }
        Font { glyphs, vert_span, ascent: vert_span * 0.8, scale }
    }

    /// A 2.4 block height: the distance from the top of a block of `lines` lines down to the lowest glyph quad of the
    /// last one. The next line starts at the larger of one `vert_span` and the lowest quad of the line before.
    pub fn block_height(&self, lines: &[String]) -> f32 {
        let s = self.scale;
        let low = |l: &str| l.chars().map(|c| self.glyph(c).bottom).fold(0.0f32, f32::max) * s;
        let mut pen = 0.0;
        for l in lines.iter().take(lines.len().saturating_sub(1)) {
            pen += (self.vert_span * s).max(low(l));
        }
        pen + lines.last().map_or(0.0, |l| low(l))
    }

    /// Width of `s` at `px` pixels per font unit.
    pub fn width(&self, px: f32, s: &str) -> f32 {
        s.chars().map(|c| self.glyph(c).advance).sum::<f32>() * px
    }

    /// Draws `s` with the top of its line at `y`; returns the x where it ends.
    pub fn draw(&self, o: &mut Overlay, x: f32, y: f32, px: f32, color: [u8; 4], s: &str) -> f32 {
        let mut pen = x;
        for c in s.chars() {
            let g = self.glyph(c);
            if let Some(atlas) = g.atlas {
                o.image(atlas, pen + g.off[0] * px, y + g.off[1] * px, g.size[0] * px, g.size[1] * px, g.uv, color);
            }
            pen += g.advance * px;
        }
        pen
    }
}

/// How far the values of each color component (r, g, b, a) spread in an
/// uncompressed texture's top level: a distance field lives in a component
/// that uses its whole range.
fn spreads(tex: &wts_formats::texture::Texture) -> [u8; 4] {
    let mut lo = [255u8; 4];
    let mut hi = [0u8; 4];
    if let (Format::Rgba8 | Format::Bgra8, Some(top)) = (tex.format, tex.mips.first()) {
        for px in top.chunks_exact(4) {
            for i in 0..4 {
                lo[i] = lo[i].min(px[i]);
                hi[i] = hi[i].max(px[i]);
            }
        }
    }
    let mut out = [0u8; 4];
    for i in 0..4 {
        // Bytes are b, g, r, a in a BGRA texture.
        let component = if matches!(tex.format, Format::Bgra8) && i != 1 && i != 3 { 2 - i } else { i };
        out[component] = hi[i].saturating_sub(lo[i]);
    }
    out
}

/// `AABBGGRR` hex (the game's order) to the overlay's `[r, g, b, a]`.
pub fn hex_color(s: &str) -> Option<[u8; 4]> {
    let s = s.trim().trim_start_matches("0x");
    if s.len() != 8 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some([v as u8, (v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8])
}

fn linear_to_srgb(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

/// A number of a layout script: plain, or `&xxxxxxxx` (the bits of a float).
pub fn script_number(s: &str) -> Option<f32> {
    let s = s.trim();
    match s.strip_prefix('&') {
        Some(hex) => u32::from_str_radix(hex, 16).ok().map(f32::from_bits),
        None => s.parse().ok(),
    }
}

pub struct Assets {
    colors: HashMap<String, [u8; 4]>,
    templates: HashMap<String, String>,
    mats: HashMap<String, Option<Img>>,
    fonts: Vec<Font>,
    font_paths: HashMap<String, Option<usize>>,
    /// `OTS_UI_DEBUG=1`: print what each material and font loaded as.
    debug: bool,
}

impl Assets {
    pub fn new(vfs: &Vfs) -> Result<Self> {
        let mut colors = HashMap::new();
        let text = String::from_utf8_lossy(&vfs.read("/locale/ui_colors.sui").context("/locale/ui_colors.sui")?).into_owned();
        let mut key: Option<String> = None;
        let quoted = |line: &str| line.split('"').nth(1).map(str::to_string);
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with("key[]") {
                key = quoted(line);
            } else if line.starts_with("val[]")
                && let (Some(k), Some(v)) = (key.take(), quoted(line))
                && let Some(c) = hex_color(&v)
            {
                colors.insert(k, c);
            }
        }
        let mut templates = HashMap::new();
        for path in ["/ui/template/text.sii", "/ui/template/text.ats.sii"] {
            for u in wts_formats::defs::units(vfs, path) {
                if let Some(t) = u.get("text") {
                    templates.insert(header(&u).1, t.to_string());
                }
            }
        }
        anyhow::ensure!(!colors.is_empty() && !templates.is_empty(), "the game's UI colors or text templates did not load");
        Ok(Assets { colors, templates, mats: HashMap::new(), fonts: Vec::new(), font_paths: HashMap::new(), debug: std::env::var("OTS_UI_DEBUG").is_ok_and(|v| v == "1") })
    }

    /// A color written as `@@clr_name@@` or as `AABBGGRR`.
    pub fn color(&self, s: &str) -> Option<[u8; 4]> {
        let s = s.trim();
        match s.strip_prefix("@@").and_then(|r| r.strip_suffix("@@")) {
            Some(name) => self.colors.get(name).copied(),
            None => hex_color(s),
        }
    }

    /// Replaces a text template (front end: multi-line templates, `screen::fix_text_templates`).
    pub fn set_template(&mut self, name: &str, text: String) {
        self.templates.insert(name.to_string(), text);
    }

    pub fn template(&self, name: &str) -> Option<&str> {
        self.templates.get(name).map(String::as_str)
    }

    pub fn font(&self, index: usize) -> &Font {
        &self.fonts[index]
    }

    /// Loads a material (`.mat`) once. `None` when it is missing or the
    /// overlay is out of atlases; the caller then draws nothing for it.
    pub fn mat(&mut self, vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, path: &str) -> Option<Img> {
        let path = path.trim();
        if let Some(known) = self.mats.get(path) {
            return *known;
        }
        let loaded = self.load_mat(vfs, o, r, path);
        if let Err(e) = &loaded {
            eprintln!("ots ui: {path}: {e:#}");
        }
        let img = loaded.ok();
        self.mats.insert(path.to_string(), img);
        img
    }

    fn load_mat(&mut self, vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, path: &str) -> Result<Img> {
        let text = String::from_utf8_lossy(&vfs.read(path)?).into_owned();
        let sdf = text.contains("ui.sdf");
        let source = text.split("source").nth(1).and_then(|s| s.split('"').nth(1)).context("no texture source")?;
        let tobj = if source.starts_with('/') { source.to_string() } else { format!("{}/{source}", path.rsplit_once('/').map_or("", |(d, _)| d)) };
        // aux[0] is the picture's size in design units, aux[1] and aux[2] the colors of its shapes.
        let aux = |n: usize| -> Option<[f32; 4]> {
            let at = text.find(&format!("aux[{n}]"))?;
            let body = text[at..].split('{').nth(1)?.split('}').next()?;
            let mut v = [0.0f32; 4];
            for (i, part) in body.split(',').take(4).enumerate() {
                v[i] = part.trim().parse().ok()?;
            }
            Some(v)
        };
        let tex = vfs.texture(&tobj, 4096).with_context(|| tobj.clone())?;
        let texels = [tex.width as f32, tex.height as f32];
        if self.debug {
            println!("ots ui: {path}: {}x{} {:?} srgb {} sdf {sdf} aux0 {:?} aux1 {:?} aux2 {:?} spreads {:?}", tex.width, tex.height, tex.format, tex.srgb, aux(0), aux(1), aux(2), spreads(&tex));
        }
        if !sdf {
            let atlas = o.add_texture(r, &tex, TexKind::Color)?;
            return Ok(Img { layers: [Some((atlas, [255; 4])), None], natural: texels, texels, sdf: false });
        }
        let one_channel = matches!(tex.format, Format::Bc4);
        let tint = |a: [f32; 4]| [linear_to_srgb(a[0]), linear_to_srgb(a[1]), linear_to_srgb(a[2]), (a[3].clamp(0.0, 1.0) * 255.0) as u8];
        // Red, green and blue all in use: one shape as a multi-channel field. Otherwise each
        // channel that varies is a shape of its own, colored by aux[1], aux[2].
        let s = spreads(&tex);
        let mut layers = [None, None];
        if one_channel || s[..3].iter().all(|&v| v > 32) || s[..3].iter().all(|&v| v <= 32) {
            let kind = if one_channel || s[..3].iter().all(|&v| v <= 32) { TexKind::Sdf(if s[3] > 32 { 3 } else { 0 }) } else { TexKind::Msdf };
            layers[0] = Some((o.add_texture(r, &tex, kind)?, tint(aux(1).unwrap_or([1.0; 4]))));
        } else {
            let mut n = 0;
            for channel in 0..2u8 {
                if s[usize::from(channel)] > 32 {
                    layers[n] = Some((o.add_texture(r, &tex, TexKind::Sdf(channel))?, tint(aux(1 + usize::from(channel)).unwrap_or([1.0; 4]))));
                    n += 1;
                }
            }
        }
        let natural = aux(0).map_or(texels, |a| [a[0], a[1]]);
        Ok(Img { layers, natural, texels, sdf: true })
    }

    /// Loads a `.font` once and returns its index for [`Assets::font`].
    pub fn load_font(&mut self, vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, path: &str) -> Option<usize> {
        if let Some(known) = self.font_paths.get(path) {
            return *known;
        }
        let loaded = self.parse_font(vfs, o, r, path);
        if let Err(e) = &loaded {
            eprintln!("ots ui: {path}: {e:#}");
        }
        let index = loaded.ok().map(|f| {
            self.fonts.push(f);
            self.fonts.len() - 1
        });
        self.font_paths.insert(path.to_string(), index);
        index
    }

    /// The `.font` text format, as its own header comments describe it:
    /// `image:` lines (material, atlas width and height, x and y scale from
    /// texels to font units, padding of the distance field in texels), then
    /// one line per glyph: code, atlas x, y, width, height, pen offset x, y,
    /// advance, image number.
    fn parse_font(&mut self, vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, path: &str) -> Result<Font> {
        let bytes = vfs.read(path)?;
        let text = String::from_utf8_lossy(&bytes);
        struct Image {
            mat: String,
            size: [f32; 2],
            scale: [f32; 2],
            pad: f32,
            atlas: Option<AtlasId>,
        }
        let mut images: Vec<Image> = Vec::new();
        let mut font = Font { glyphs: Box::new([Glyph::default(); 96]), vert_span: 20.0, ascent: 0.0, scale: 1.0 };
        let number = |s: &str| -> Option<f32> { s.split('#').next()?.trim().parse().ok() };
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("vert_span:") {
                font.vert_span = number(v).unwrap_or(font.vert_span);
            } else if let Some(v) = line.strip_prefix("# Max pixels 'above the line':") {
                font.ascent = number(v).unwrap_or(0.0);
            } else if let Some(v) = line.strip_prefix("default_scale:") {
                font.scale = number(v).unwrap_or(1.0);
            } else if let Some(v) = line.strip_prefix("image:") {
                let p: Vec<&str> = v.split(',').map(str::trim).collect();
                anyhow::ensure!(p.len() >= 6, "image line: {line}");
                let f = |i: usize| number(p[i]).unwrap_or(1.0);
                images.push(Image { mat: p[0].to_string(), size: [f(1), f(2)], scale: [f(3), f(4)], pad: f(5), atlas: None });
            } else if let Some(v) = line.strip_prefix('x') {
                let p: Vec<&str> = v.split(',').map(str::trim).collect();
                if p.len() < 9 {
                    continue;
                }
                let Ok(code) = u32::from_str_radix(p[0], 16) else { continue };
                if !(32..127).contains(&code) {
                    continue;
                }
                let f = |i: usize| number(p[i]).unwrap_or(0.0);
                let image = f(8) as usize;
                let Some(im) = images.get_mut(image) else { continue };
                // Every column of the table is in texels of its image.
                let mut g = Glyph { advance: f(7) * im.scale[0], bottom: if f(3) > 0.0 && f(4) > 0.0 { (f(6) + f(4)) * im.scale[1] } else { 0.0 }, ..Glyph::default() };
                if f(3) > 0.0 && f(4) > 0.0 {
                    if im.atlas.is_none() {
                        // A font atlas is a one-shape distance field; the material names its texture.
                        let mat = String::from_utf8_lossy(&vfs.read(&im.mat)?).into_owned();
                        let source = mat.split("source").nth(1).and_then(|s| s.split('"').nth(1)).context("font material without a texture")?;
                        let tobj = if source.starts_with('/') { source.to_string() } else { format!("{}/{source}", im.mat.rsplit_once('/').map_or("", |(d, _)| d)) };
                        let tex = vfs.texture(&tobj, 8192).with_context(|| tobj.clone())?;
                        if self.debug {
                            println!("ots ui: {path} image {image}: {}x{} {:?} spreads {:?}", tex.width, tex.height, tex.format, spreads(&tex));
                        }
                        im.size = [tex.width as f32, tex.height as f32];
                        im.atlas = Some(o.add_texture(r, &tex, TexKind::Msdf)?);
                    }
                    let (pad, [w, h], [sx, sy]) = (im.pad, im.size, im.scale);
                    g.atlas = im.atlas;
                    g.uv = [(f(1) - pad) / w, (f(2) - pad) / h, (f(1) + f(3) + pad) / w, (f(2) + f(4) + pad) / h];
                    g.off = [(f(5) - pad) * sx, (f(6) - pad) * sy];
                    g.size = [(f(3) + 2.0 * pad) * sx, (f(4) + 2.0 * pad) * sy];
                }
                font.glyphs[code as usize - 32] = g;
            }
        }
        if font.ascent <= 0.0 || font.ascent > font.vert_span {
            font.ascent = font.vert_span * 0.8;
        }
        anyhow::ensure!(font.glyphs.iter().any(|g| g.atlas.is_some()), "no glyphs");
        Ok(font)
    }

    // ---- markup ---------------------------------------------------------------

    /// Compiles a markup string. Materials and fonts it names are loaded now.
    pub fn compile(&mut self, vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, src: &str) -> Markup {
        let mut ops = Vec::new();
        let mut rest = src;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix('<')
                && let Some(end) = after.find('>')
            {
                self.tag(vfs, o, r, &after[..end], &mut ops);
                rest = &after[end + 1..];
                continue;
            }
            let end = rest[1..].find('<').map_or(rest.len(), |i| i + 1);
            let text = rest[..end].replace(['\n', '\r', '\t'], "");
            if !text.is_empty() {
                ops.push(Op::Text(pieces(&text)));
            }
            rest = &rest[end..];
        }
        Markup { ops }
    }

    fn tag(&mut self, vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, tag: &str, ops: &mut Vec<Op>) {
        let mut words = tag.split_whitespace();
        let name = words.next().unwrap_or("");
        let attrs: Vec<(&str, &str)> = words.filter_map(|w| w.split_once('=')).collect();
        let get = |k: &str| attrs.iter().find(|(key, _)| *key == k).map(|(_, v)| v.trim_matches('"'));
        match name {
            "align" => {
                let h = get("hstyle").map(|v| match v {
                    "center" => Side::Center,
                    "right" => Side::End,
                    _ => Side::Start,
                });
                let v = get("vstyle").map(|v| match v {
                    "center" => Side::Center,
                    "bottom" => Side::End,
                    _ => Side::Start,
                });
                // `bottom=N`: the block is placed inside the top N units of the box.
                if let Some(n) = get("bottom").and_then(|v| v.parse::<f32>().ok()) {
                    ops.push(Op::Box(n));
                }
                ops.push(Op::Align(h, v));
            }
            "font" => {
                let font = get("face").and_then(|p| self.load_font(vfs, o, r, p));
                let scale = |k: &str| get(k).and_then(|v| v.parse().ok()).unwrap_or(1.0);
                ops.push(Op::Font(font, scale("xscale"), scale("yscale")));
            }
            "/font" => ops.push(Op::FontEnd),
            "color" => {
                if let Some(v) = get("value") {
                    ops.push(Op::Color(self.color_src(v)));
                }
            }
            "br" => {
                // `offset=N`: N units below a full line; `pitch=N` (ours, for wrapped texts): N units from line to line.
                let n = |k: &str| get(k).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                ops.push(Op::Br { extra: n("offset"), pitch: n("pitch") });
            }
            "ret" => ops.push(Op::Ret),
            "margin" => {
                let n = |k: &str| get(k).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                ops.push(Op::Margin(n("left"), n("right")));
            }
            "offset" => {
                let n = |k: &str| get(k).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                ops.push(Op::Offset(n("hshift"), n("vshift")));
            }
            "img" => {
                let Some(img) = get("src").and_then(|p| self.mat(vfs, o, r, p)) else { return };
                let dim = |k: &str, stretch: &str| parse_dim(get(k), get(stretch));
                let crop = |k: &str| -> Crop {
                    match get(k) {
                        None => Crop::None,
                        Some(v) => match (v.strip_prefix('p'), v.strip_prefix('%')) {
                            (Some(px), _) => px.parse().map_or(Crop::None, Crop::Texels),
                            (_, Some(arg)) => arg.parse().map_or(Crop::None, Crop::Arg),
                            _ => v.parse().map_or(Crop::None, Crop::Fraction),
                        },
                    }
                };
                ops.push(Op::Img { img, w: dim("width", "xscale"), h: dim("height", "yscale"), color: get("color").map(|v| self.color_src(v)), crop: [crop("left"), crop("right"), crop("top"), crop("bottom")] });
            }
            _ => {}
        }
    }

    fn color_src(&self, v: &str) -> ColorSrc {
        match v.strip_prefix('%').and_then(|n| n.parse().ok()) {
            Some(n) => ColorSrc::Arg(n),
            None => ColorSrc::Fixed(self.color(v).unwrap_or([255; 4])),
        }
    }

    /// Draws compiled markup into `rect` (x, y, width, height in window
    /// pixels), `u` pixels per design unit. `args` fill `%0`, `%1`, ...
    /// `alpha` fades the whole thing.
    pub fn draw(&self, o: &mut Overlay, m: &Markup, args: &[&str], rect: [f32; 4], u: f32, alpha: f32) {
        let mut state = State { font: None, sx: 1.0, sy: 1.0, color: [255; 4], color_set: false, h: Side::Start, v: Side::Start, box_h: 0.0, margin: [0.0; 2] };
        // Layers: `<ret>` goes back to the start and draws over.
        let mut start = 0;
        while start <= m.ops.len() {
            // A vertical alignment that follows pictures or text starts a layer of its own (the
            // window background's bottom corners sit on the bottom edge, not after the fill).
            let drawn = |op: &Op| matches!(op, Op::Text(_) | Op::Img { .. });
            let end = (start..m.ops.len())
                .find(|&i| matches!(m.ops[i], Op::Ret) || (matches!(m.ops[i], Op::Align(_, Some(_))) && m.ops[start..i].iter().any(drawn)))
                .unwrap_or(m.ops.len());
            let layer = &m.ops[start..end];
            let next = if matches!(m.ops.get(end), Some(Op::Ret)) { end + 1 } else { end };
            let mut lines = Lines::default();
            let mut probe = state;
            self.run(None, layer, args, rect, u, alpha, &mut probe, &mut lines);
            self.run(Some(o), layer, args, rect, u, alpha, &mut state, &mut lines);
            if matches!(m.ops.get(end), Some(Op::Ret)) {
                // Each layer starts with the default alignment.
                (state.h, state.v, state.box_h, state.margin) = (Side::Start, Side::Start, 0.0, [0.0; 2]);
            }
            start = next;
            if end >= m.ops.len() {
                break;
            }
        }
    }

    /// One pass over a layer: with `o` absent it measures the lines, with `o`
    /// present it draws using those measurements.
    #[allow(clippy::too_many_arguments)]
    fn run(&self, mut o: Option<&mut Overlay>, ops: &[Op], args: &[&str], rect: [f32; 4], u: f32, alpha: f32, st: &mut State, lines: &mut Lines) {
        let drawing = o.is_some();
        let fade = |c: [u8; 4]| [c[0], c[1], c[2], (f32::from(c[3]) * alpha) as u8];
        let arg = |n: u8| args.get(usize::from(n)).copied().unwrap_or("");
        let resolve = |c: &ColorSrc| match c {
            ColorSrc::Fixed(c) => *c,
            ColorSrc::Arg(n) => self.color(arg(*n)).unwrap_or([255; 4]),
        };
        // A line break moves down by the font's height above the base line, not by the whole line
        // (measured on the two-line speed texts of a stock picture); the last line keeps its full height.
        let last = lines.n.max(1) - 1;
        let total: f32 = lines.adv[..last].iter().sum::<f32>() + lines.h[last];
        let top = |v: Side, h: f32| match v {
            Side::Start => rect[1],
            Side::Center => rect[1] + (h - total) * 0.5,
            Side::End => rect[1] + h - total,
        };
        let left = |h: Side, width: f32, m: [f32; 2]| match h {
            Side::Start => rect[0] + m[0],
            Side::Center => rect[0] + m[0] + (rect[2] - m[0] - m[1] - width) * 0.5,
            Side::End => rect[0] + rect[2] - m[1] - width,
        };
        let (mut line, mut x, mut y, mut started) = (0usize, 0.0f32, 0.0f32, false);
        let (mut shift_x, mut shift_y) = (0.0f32, 0.0f32);
        // Width already taken on this line: a stretched or negative width fills what is left of it
        // (stock's three-piece rows only add up to the box this way).
        let mut used = 0.0f32;
        if !drawing {
            *lines = Lines::default();
        }
        for op in ops {
            // The alignment in force when a line starts places it.
            if drawing && !started && matches!(op, Op::Text(_) | Op::Img { .. }) {
                if line == 0 {
                    y = top(st.v, if st.box_h > 0.0 { st.box_h } else { rect[3] });
                }
                x = left(st.h, lines.w[line.min(MAX_LINES - 1)], st.margin);
                started = true;
            }
            match op {
                Op::Box(n) => st.box_h = n * u,
                Op::Margin(l, r) => {
                    let right = if *r < 0.0 { -r * u } else if *r > 0.0 { (rect[2] - r * u).max(0.0) } else { 0.0 };
                    st.margin = [l * u, right];
                }
                Op::Align(h, v) => {
                    st.h = h.unwrap_or(st.h);
                    st.v = v.unwrap_or(st.v);
                }
                Op::Font(f, sx, sy) => (st.font, st.sx, st.sy) = (f.or(st.font), *sx, *sy),
                Op::FontEnd => (st.sx, st.sy) = (1.0, 1.0),
                Op::Color(c) => (st.color, st.color_set) = (resolve(c), true),
                Op::Offset(h, v) => {
                    shift_x += h * u;
                    shift_y += v * u;
                    if !drawing {
                        lines.w[line.min(MAX_LINES - 1)] += h * u;
                    }
                }
                Op::Br { extra, pitch } => {
                    if !drawing {
                        // An empty line is as tall as the font.
                        let l = line.min(MAX_LINES - 1);
                        if lines.h[l] == 0.0 {
                            lines.h[l] = st.font.map_or(0.0, |f| self.fonts[f].vert_span * self.fonts[f].scale * st.sy * u);
                        }
                        lines.adv[l] = lines.h[l] * st.font.map_or(1.0, |f| self.fonts[f].ascent / self.fonts[f].vert_span);
                        if *pitch > 0.0 {
                            lines.adv[l] = pitch * u;
                        } else if *extra != 0.0 {
                            // A full line plus the extra units (A 2.4 widget: rows at about 10, 35 and 70).
                            lines.adv[l] = lines.h[l] + extra * u;
                        }
                    } else {
                        y += lines.adv[line.min(MAX_LINES - 1)];
                    }
                    line += 1;
                    started = false;
                    used = 0.0;
                    shift_x = 0.0;
                }
                Op::Ret => {}
                Op::Text(parts) => {
                    let Some(f) = st.font.map(|f| &self.fonts[f]) else { continue };
                    let (px, py) = (f.scale * st.sx * u, f.scale * st.sy * u);
                    let height = f.vert_span * py;
                    let l = line.min(MAX_LINES - 1);
                    for part in parts {
                        let s = match part {
                            Piece::Lit(s) => s.as_str(),
                            Piece::Arg(n) => arg(*n),
                        };
                        match o.as_deref_mut() {
                            None => {
                                lines.w[l] += f.width(px, s);
                                used += f.width(px, s);
                            }
                            Some(o) => {
                                // The glyph table is in x units; a different y scale is rare and small.
                                let ty = y + shift_y + (lines.h[l] - height) * 0.5;
                                x = f.draw(o, (x + shift_x).round(), ty.round(), px, fade(st.color), s) - shift_x;
                                used += f.width(px, s);
                            }
                        }
                    }
                    if !drawing {
                        lines.h[l] = lines.h[l].max(height);
                        lines.n = lines.n.max(l + 1);
                    }
                }
                Op::Img { img, w, h, color, crop } => {
                    let frac = |c: Crop, texels: f32, default: f32| match c {
                        Crop::None => default,
                        Crop::Texels(p) => p / texels,
                        Crop::Fraction(v) => v,
                        Crop::Arg(n) => arg(n).trim().parse().unwrap_or(default),
                    };
                    let uv = [frac(crop[0], img.texels[0], 0.0), frac(crop[2], img.texels[1], 0.0), frac(crop[1], img.texels[0], 1.0), frac(crop[3], img.texels[1], 1.0)];
                    let size = |d: Dim, natural: f32, span: f32, room: f32| match d {
                        Dim::Stretch => room,
                        Dim::Units(v) => v * u,
                        Dim::Less(v) => room - v * u,
                        Dim::Natural => natural * span.abs() * u,
                    };
                    // A row that is already full pushes the next image to a new line (the three-piece panel
                    // backgrounds: top row, stretched middle, bottom row, all in one layer without a break).
                    if used > 0.0 && used >= rect[2] - 0.5 {
                        let l0 = line.min(MAX_LINES - 1);
                        if drawing {
                            y += lines.adv[l0];
                        } else {
                            lines.adv[l0] = lines.h[l0];
                        }
                        line += 1;
                        used = 0.0;
                        shift_x = 0.0;
                        if drawing {
                            x = left(st.h, lines.w[line.min(MAX_LINES - 1)], st.margin);
                        }
                    }
                    let width = size(*w, img.natural[0], uv[2] - uv[0], (rect[2] - used).max(0.0)).max(0.0);
                    used += width;
                    // A height that fills or leaves room takes what is left of the box below the rows already placed.
                    let above: f32 = lines.adv[..line.min(MAX_LINES - 1)].iter().sum();
                    let height = size(*h, img.natural[1], uv[3] - uv[1], (rect[3] - above).max(0.0));
                    let l = line.min(MAX_LINES - 1);
                    match o.as_deref_mut() {
                        None => {
                            lines.w[l] += width;
                            lines.h[l] = lines.h[l].max(height);
                            lines.n = lines.n.max(l + 1);
                        }
                        Some(o) => {
                            let iy = y + shift_y + (lines.h[l] - height) * 0.5;
                            let own = color.as_ref().map(&resolve).or(st.color_set.then_some(st.color));
                            for (atlas, base) in img.layers.iter().flatten() {
                                // A material's own color is used when the markup gives none.
                                let c = if img.sdf { own.unwrap_or(*base) } else { own.unwrap_or([255; 4]) };
                                o.image(*atlas, x + shift_x, iy, width, height, uv, fade(c));
                                if own.is_some() {
                                    break;
                                }
                            }
                            x += width;
                        }
                    }
                }
            }
        }
    }
}

const MAX_LINES: usize = 6;

#[derive(Clone, Copy, Default)]
struct Lines {
    w: [f32; MAX_LINES],
    h: [f32; MAX_LINES],
    /// How far the break after each line moves down.
    adv: [f32; MAX_LINES],
    n: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Start,
    Center,
    End,
}

#[derive(Clone, Copy)]
struct State {
    font: Option<usize>,
    sx: f32,
    sy: f32,
    color: [u8; 4],
    color_set: bool,
    h: Side,
    v: Side,
    /// Height of the place an alignment works in (0: the whole box).
    box_h: f32,
    /// Left and right inset of the box a margin leaves (pixels).
    margin: [f32; 2],
}

enum Piece {
    Lit(String),
    Arg(u8),
}

/// Splits text at `%0` .. `%9`.
fn pieces(text: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut lit = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%'
            && let Some(d) = chars.peek().and_then(|d| d.to_digit(10))
        {
            chars.next();
            if !lit.is_empty() {
                out.push(Piece::Lit(std::mem::take(&mut lit)));
            }
            out.push(Piece::Arg(d as u8));
            continue;
        }
        lit.push(c);
    }
    if !lit.is_empty() {
        out.push(Piece::Lit(lit));
    }
    out
}

#[derive(Clone, Copy)]
enum ColorSrc {
    Fixed([u8; 4]),
    Arg(u8),
}

/// An image size from its `width`/`height` value and its `xscale`/`yscale` value. A negative size next to `stretch`
/// still counts (`xscale=stretch width=-16`: what is left, less 16): taking the plain stretch made the second piece of
/// the notice background's top row fill the row, so the third piece wrapped onto a row of its own (A 2.4 notice: 111 px
/// tall where the rule gives 72.6).
fn parse_dim(size: Option<&str>, scale: Option<&str>) -> Dim {
    let explicit = size.and_then(|v| v.parse::<f32>().ok());
    if matches!(scale, Some("stretch" | "stretch_full")) && !explicit.is_some_and(|v| v < 0.0) {
        return Dim::Stretch;
    }
    match explicit {
        Some(v) if v < 0.0 => Dim::Less(-v),
        Some(v) => Dim::Units(v),
        None => Dim::Natural,
    }
}

/// The three-piece panel of a widget (`btn.reminder.widget.launcher`) in a box `w` x `h` px at `u` px per unit, with corner
/// pieces of `corner` px: the width of each piece of the top row, then the height of the top, middle and bottom rows.
#[cfg(test)]
fn panel_rows(w: f32, h: f32, corner: f32, u: f32) -> ([f32; 3], [f32; 3]) {
    let Dim::Less(v) = parse_dim(Some("-16"), Some("stretch")) else { return ([0.0; 3], [0.0; 3]) };
    // Row 1: corner, middle (the room left less 16 units), then a stretch that takes the rest.
    let second = (w - corner) - v * u;
    let cols = [corner, second, w - corner - second];
    // Rows: top corner row, a middle that leaves 16 units of what is left below the top row, a bottom row of natural height.
    let mid = (h - corner) - v * u;
    (cols, [corner, mid, corner])
}

#[cfg(test)]
mod dim_tests {
    use super::*;

    /// The notice panel is one row of three pieces and three rows high: 260 px wide, 72.57 px tall (A 2.4 rule), not 111.
    #[test]
    fn notice_panel_fills_exactly_its_box() {
        assert!(matches!(parse_dim(Some("-16"), Some("stretch")), Dim::Less(v) if v == 16.0));
        assert!(matches!(parse_dim(None, Some("stretch")), Dim::Stretch));
        assert!(matches!(parse_dim(Some("20"), None), Dim::Units(v) if v == 20.0));
        let (cols, rows) = panel_rows(260.0, 72.572754, 12.8, 0.8);
        assert!((cols[2] - 12.8).abs() < 0.01, "the third piece is a corner again, not a row of its own: {cols:?}");
        assert!((cols.iter().sum::<f32>() - 260.0).abs() < 0.01, "{cols:?}");
        assert!((rows.iter().sum::<f32>() - 72.572754).abs() < 0.01, "{rows:?}");
    }
}

#[derive(Clone, Copy)]
enum Dim {
    Natural,
    Units(f32),
    /// The rectangle's size less this many units.
    Less(f32),
    Stretch,
}

#[derive(Clone, Copy)]
enum Crop {
    None,
    Texels(f32),
    Fraction(f32),
    Arg(u8),
}

enum Op {
    Align(Option<Side>, Option<Side>),
    /// Height of the place an alignment works in (design units); 0 is the whole box.
    Box(f32),
    /// Left inset, and the right edge: negative is an inset from the right, positive a distance from the left (design units).
    Margin(f32, f32),
    Font(Option<usize>, f32, f32),
    FontEnd,
    Color(ColorSrc),
    Text(Vec<Piece>),
    Img { img: Img, w: Dim, h: Dim, color: Option<ColorSrc>, crop: [Crop; 4] },
    Br { extra: f32, pitch: f32 },
    Ret,
    Offset(f32, f32),
}

/// Compiled markup ([`Assets::compile`]).
pub struct Markup {
    ops: Vec<Op>,
}

// ---- layout scripts -----------------------------------------------------------

/// The class and name of a unit. The shared SII reader splits a header at its
/// first colon, which cuts a class like `ui::group` in two: this puts it back.
fn header(unit: &Unit) -> (String, String) {
    match unit.name.strip_prefix(':').and_then(|rest| rest.split_once(" : ")) {
        Some((class, name)) => (format!("{}::{}", unit.kind, class.trim()), name.trim().to_string()),
        None => (unit.kind.clone(), unit.name.clone()),
    }
}

/// One unit of a layout script.
pub struct Element {
    pub kind: String,
    pub name: String,
    pub id: i32,
    /// Left, right, top, bottom in design units, y up from the bottom.
    pub coords: [f32; 4],
    pub parent: String,
    pub unit: Unit,
}

/// The units of one `/ui/*.sii` layout script, in file order.
pub struct Script {
    pub elements: Vec<Element>,
}

impl Script {
    pub fn load(vfs: &Vfs, path: &str) -> Result<Script> {
        let units = wts_formats::defs::units(vfs, path);
        anyhow::ensure!(!units.is_empty(), "{path}: no units");
        let elements = units
            .into_iter()
            .map(|unit| {
                let n = |k: &str| unit.get(k).and_then(script_number).unwrap_or(0.0);
                Element {
                    kind: header(&unit).0,
                    name: header(&unit).1,
                    id: unit.get("id").and_then(|v| v.trim().parse().ok()).unwrap_or(0),
                    coords: [n("coords_l"), n("coords_r"), n("coords_t"), n("coords_b")],
                    parent: unit.get("my_parent").unwrap_or("").to_string(),
                    unit,
                }
            })
            .collect();
        Ok(Script { elements })
    }

    pub fn by_id(&self, id: i32) -> Option<&Element> {
        self.elements.iter().find(|e| e.id == id && id != 0)
    }

    /// True when `e` is `ancestor` or sits under it.
    pub fn under(&self, e: &Element, ancestor: &str) -> bool {
        let mut at = e;
        for _ in 0..32 {
            if at.name == ancestor {
                return true;
            }
            match self.elements.iter().find(|p| p.name == at.parent) {
                Some(p) => at = p,
                None => return false,
            }
        }
        false
    }
}
