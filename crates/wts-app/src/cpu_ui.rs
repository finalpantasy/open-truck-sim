//! A small CPU painter for the game's own UI pieces: text from its multi-channel distance
//! field fonts and pictures from its `.mat` files, drawn into a plain RGBA picture that
//! becomes a texture (dash screens and license plates, `dash.rs`, `plates.rs`).
//!
//! The overlay in `ui/mod.rs` draws the same markup on the GPU straight onto the window;
//! a texture on the truck needs the pixels, so this is a second, small copy of its rules:
//! tags `<align>`, `<font>`, `<color>`, `<offset>`, `<br>`, `<ret>`, `<img>`; line heights
//! and the way a break moves down are the ones `ui/mod.rs` measured against stock pictures.
//!
//! Sources, all public: the `.font` text format is described by its own header comments
//! (atlas rectangle, plane offsets, advance, image, SDF padding); the markup tags are the
//! SCS modding wiki's "UI" pages and the game's own `/ui/template/*.sii` files read at
//! run time; the multi-channel distance field decode (median of red, green, blue, edge at
//! one half) is the published technique of Chlumsky's msdfgen.
//! Nothing is drawn per frame: a picture is painted when its values change.

use std::collections::HashMap;

use wts_cook::CookedTexture;
use wts_formats::texture::{Format, Texture};
use wts_formats::vfs::Vfs;

/// A decoded picture, straight alpha.
pub struct Pic {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[u8; 4]>,
}

/// Decodes the texels `x0..x1`, `y0..y1` of a texture's top level. Only the blocks that
/// the rectangle touches are decoded (a font atlas is far larger than one glyph).
fn decode_region(t: &Texture, x0: i32, y0: i32, x1: i32, y1: i32) -> Pic {
    let (tw, th) = (t.width as i32, t.height as i32);
    let (x0, y0, x1, y1) = (x0.clamp(0, tw), y0.clamp(0, th), x1.clamp(0, tw), y1.clamp(0, th));
    let (w, h) = ((x1 - x0).max(0) as usize, (y1 - y0).max(0) as usize);
    let mut px = vec![[0u8; 4]; w * h];
    let Some(data) = t.mips.first() else { return Pic { w, h, px } };
    if w == 0 || h == 0 {
        return Pic { w, h, px };
    }
    let mut put = |x: i32, y: i32, c: [u8; 4]| {
        if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
            px[(y - y0) as usize * w + (x - x0) as usize] = c;
        }
    };
    match t.format {
        Format::Rgba8 | Format::Bgra8 => {
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * tw + x) as usize * 4;
                    if let Some(p) = data.get(i..i + 4) {
                        put(x, y, if t.format == Format::Bgra8 { [p[2], p[1], p[0], p[3]] } else { [p[0], p[1], p[2], p[3]] });
                    }
                }
            }
        }
        f if f.is_bc() => {
            let bw = (tw as usize).div_ceil(4);
            let bytes = f.block_bytes();
            let mut out = [0u8; 64];
            for by in (y0 / 4)..=((y1 - 1) / 4) {
                for bx in (x0 / 4)..=((x1 - 1) / 4) {
                    let at = (by as usize * bw + bx as usize) * bytes;
                    let Some(b) = data.get(at..at + bytes) else { continue };
                    let texel = |out: &[u8; 64], i: usize| -> [u8; 4] {
                        match f {
                            Format::Bc4 => [out[i], out[i], out[i], 255],
                            Format::Bc5 => [out[i * 2], out[i * 2 + 1], 0, 255],
                            _ => [out[i * 4], out[i * 4 + 1], out[i * 4 + 2], out[i * 4 + 3]],
                        }
                    };
                    match f {
                        Format::Bc1 => bcdec_rs::bc1(b, &mut out, 16),
                        Format::Bc2 => bcdec_rs::bc2(b, &mut out, 16),
                        Format::Bc3 => bcdec_rs::bc3(b, &mut out, 16),
                        Format::Bc4 => bcdec_rs::bc4(b, &mut out, 4, false),
                        Format::Bc5 => bcdec_rs::bc5(b, &mut out, 8, false),
                        _ => bcdec_rs::bc7(b, &mut out, 16),
                    }
                    let pitch = match f {
                        Format::Bc4 => 4,
                        Format::Bc5 => 4,
                        _ => 4,
                    };
                    for r in 0..4usize {
                        for c in 0..4usize {
                            put(bx * 4 + c as i32, by * 4 + r as i32, texel(&out, r * pitch + c));
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Pic { w, h, px }
}

/// The picture a `.mat` file names (`source`), whole, with its texel size.
pub fn load_pic(vfs: &Vfs, mat: &str) -> Option<Pic> {
    let text = String::from_utf8_lossy(&vfs.read(mat).ok()?).into_owned();
    let source = text.split("source").nth(1)?.split('"').nth(1)?;
    let tobj = if source.starts_with('/') { source.to_string() } else { format!("{}/{source}", mat.rsplit_once('/').map_or("", |(d, _)| d)) };
    let t = vfs.texture(&tobj, 4096).ok()?;
    let mut pic = decode_region(&t, 0, 0, t.width as i32, t.height as i32);
    if text.contains("ui.sdf") {
        bake_field(&mut pic, &text);
    }
    Some(pic)
}

/// Turns a distance-field picture (`ui.sdf.rfx`) into a plain one, the way the overlay's
/// shader shows it (`ui/mod.rs`, `load_mat`): red, green and blue all in use is one shape
/// (their median is the distance); otherwise each of red and green that varies is a shape of
/// its own, colored by the material's `aux[1]` and `aux[2]`; a field kept in alpha alone is
/// one shape. The shape's edge is the field's one-half contour.
fn bake_field(pic: &mut Pic, mat: &str) {
    let aux = |n: usize| -> [f32; 4] {
        let read = || -> Option<[f32; 4]> {
            let at = mat.find(&format!("aux[{n}]"))?;
            let body = mat[at..].split('{').nth(1)?.split('}').next()?;
            let mut v = [0.0f32; 4];
            for (i, part) in body.split(',').take(4).enumerate() {
                v[i] = part.trim().parse().ok()?;
            }
            Some(v)
        };
        read().unwrap_or([1.0; 4])
    };
    let colors = [aux(1), aux(2)];
    let to_srgb = |v: f32| if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.max(0.0).powf(1.0 / 2.4) - 0.055 };
    let mut spread = [(255u8, 0u8); 4];
    for p in &pic.px {
        for c in 0..4 {
            spread[c] = (spread[c].0.min(p[c]), spread[c].1.max(p[c]));
        }
    }
    let varies = |c: usize| spread[c].1.saturating_sub(spread[c].0) > 32;
    let rgb = [varies(0), varies(1), varies(2)];
    let alpha = varies(3);
    // An eighth of the field's range to each side of the contour.
    let cover = |d: u8| ((f32::from(d) / 255.0 - 0.5) * 8.0 + 0.5).clamp(0.0, 1.0);
    for p in &mut pic.px {
        let mut layers = [(0.0f32, colors[0]); 2];
        if rgb.iter().all(|v| *v) {
            layers[0].0 = cover(p[0].min(p[1]).max(p[0].max(p[1]).min(p[2])));
        } else if rgb.iter().all(|v| !*v) {
            layers[0].0 = cover(if alpha { p[3] } else { p[0] });
        } else {
            for c in 0..2 {
                if rgb[c] {
                    layers[c] = (cover(p[c]), colors[c]);
                }
            }
        }
        let mut out = [0.0f32; 4];
        for (cov, color) in layers {
            let a = cov * color[3].clamp(0.0, 1.0);
            for c in 0..3 {
                out[c] = to_srgb(color[c]) * a + out[c] * (1.0 - a);
            }
            out[3] = a + out[3] * (1.0 - a);
        }
        let k = if out[3] > 0.0 { 255.0 / out[3] } else { 0.0 };
        *p = [(out[0] * k) as u8, (out[1] * k) as u8, (out[2] * k) as u8, (out[3] * 255.0) as u8];
    }
}

/// A float canvas with premultiplied alpha; drawing blends over what is there.
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Canvas {
        Canvas { w, h, px: vec![[0.0; 4]; w * h] }
    }

    pub fn clear(&mut self, c: [u8; 4]) {
        let a = f32::from(c[3]) / 255.0;
        self.px.fill([f32::from(c[0]) / 255.0 * a, f32::from(c[1]) / 255.0 * a, f32::from(c[2]) / 255.0 * a, a]);
    }

    fn over(&mut self, x: usize, y: usize, rgb: [f32; 3], a: f32) {
        let d = &mut self.px[y * self.w + x];
        let k = 1.0 - a;
        *d = [rgb[0] * a + d[0] * k, rgb[1] * a + d[1] * k, rgb[2] * a + d[2] * k, a + d[3] * k];
    }

    /// Lays a flat color over the canvas through a coverage mask (one value per pixel).
    pub fn mask(&mut self, mask: &[f32], rgb: [u8; 3]) {
        let c = [f32::from(rgb[0]) / 255.0, f32::from(rgb[1]) / 255.0, f32::from(rgb[2]) / 255.0];
        for (d, &a) in self.px.iter_mut().zip(mask) {
            if a > 0.0 {
                let k = 1.0 - a;
                *d = [c[0] * a + d[0] * k, c[1] * a + d[1] * k, c[2] * a + d[2] * k, a + d[3] * k];
            }
        }
    }

    /// Draws `pic` (cropped to `uv`, left, top, right, bottom as fractions) into the rectangle
    /// `rect` (x, y, width, height), bilinear, multiplied by `tint`.
    pub fn pic(&mut self, pic: &Pic, rect: [f32; 4], uv: [f32; 4], tint: [u8; 4]) {
        if pic.w == 0 || rect[2] <= 0.0 || rect[3] <= 0.0 {
            return;
        }
        let (x0, y0) = (rect[0].floor().max(0.0) as usize, rect[1].floor().max(0.0) as usize);
        let (x1, y1) = (((rect[0] + rect[2]).ceil().max(0.0) as usize).min(self.w), ((rect[1] + rect[3]).ceil().max(0.0) as usize).min(self.h));
        let t = [f32::from(tint[0]) / 255.0, f32::from(tint[1]) / 255.0, f32::from(tint[2]) / 255.0, f32::from(tint[3]) / 255.0];
        for y in y0..y1 {
            for x in x0..x1 {
                let (fx, fy) = ((x as f32 + 0.5 - rect[0]) / rect[2], (y as f32 + 0.5 - rect[1]) / rect[3]);
                if !(0.0..1.0).contains(&fx) || !(0.0..1.0).contains(&fy) {
                    continue;
                }
                let sx = (uv[0] + (uv[2] - uv[0]) * fx) * pic.w as f32 - 0.5;
                let sy = (uv[1] + (uv[3] - uv[1]) * fy) * pic.h as f32 - 0.5;
                let c = sample(pic, sx, sy);
                self.over(x, y, [c[0] * t[0], c[1] * t[1], c[2] * t[2]], c[3] * t[3]);
            }
        }
    }

    /// The canvas as straight RGBA8, reduced to `w` by `h` with exact area weights.
    pub fn reduce(&self, w: usize, h: usize) -> Vec<u8> {
        let mut out = vec![0u8; w * h * 4];
        let (kx, ky) = (self.w as f32 / w as f32, self.h as f32 / h as f32);
        for y in 0..h {
            for x in 0..w {
                let (sx0, sx1, sy0, sy1) = (x as f32 * kx, (x + 1) as f32 * kx, y as f32 * ky, (y + 1) as f32 * ky);
                let mut acc = [0.0f32; 4];
                let mut wsum = 0.0;
                for yy in (sy0.floor() as usize)..(sy1.ceil() as usize).min(self.h) {
                    let wy = (sy1.min(yy as f32 + 1.0) - sy0.max(yy as f32)).max(0.0);
                    for xx in (sx0.floor() as usize)..(sx1.ceil() as usize).min(self.w) {
                        let wx = (sx1.min(xx as f32 + 1.0) - sx0.max(xx as f32)).max(0.0);
                        let p = self.px[yy * self.w + xx];
                        for i in 0..4 {
                            acc[i] += p[i] * wx * wy;
                        }
                        wsum += wx * wy;
                    }
                }
                let a = acc[3] / wsum.max(1e-6);
                let o = &mut out[(y * w + x) * 4..][..4];
                for i in 0..3 {
                    o[i] = if a > 1e-4 { (acc[i] / wsum.max(1e-6) / a * 255.0 + 0.5).clamp(0.0, 255.0) as u8 } else { 0 };
                }
                o[3] = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
        out
    }
}

fn sample(p: &Pic, x: f32, y: f32) -> [f32; 4] {
    let (x, y) = (x.clamp(0.0, p.w as f32 - 1.0), y.clamp(0.0, p.h as f32 - 1.0));
    let (ix, iy) = (x.floor() as usize, y.floor() as usize);
    let (fx, fy) = (x - ix as f32, y - iy as f32);
    let (jx, jy) = ((ix + 1).min(p.w - 1), (iy + 1).min(p.h - 1));
    let at = |x: usize, y: usize| {
        let c = p.px[y * p.w + x];
        let a = f32::from(c[3]) / 255.0;
        [f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0, a]
    };
    let (a, b, c, d) = (at(ix, iy), at(jx, iy), at(ix, jy), at(jx, jy));
    let mut o = [0.0; 4];
    for i in 0..4 {
        o[i] = (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy;
    }
    o
}

/// A cooked RGBA8 texture with a box-filtered mip chain of `levels` levels, from straight RGBA8.
pub fn texture(w: usize, h: usize, rgba: Vec<u8>, levels: usize) -> CookedTexture {
    let mut mips = vec![rgba];
    let (mut mw, mut mh) = (w, h);
    while mips.len() < levels && mw > 1 && mh > 1 {
        let prev = mips.last().unwrap();
        let (nw, nh) = (mw / 2, mh / 2);
        let mut next = vec![0u8; nw * nh * 4];
        for y in 0..nh {
            for x in 0..nw {
                for c in 0..4 {
                    let s = |dx: usize, dy: usize| u32::from(prev[((y * 2 + dy) * mw + x * 2 + dx) * 4 + c]);
                    next[(y * nw + x) * 4 + c] = ((s(0, 0) + s(1, 0) + s(0, 1) + s(1, 1) + 2) / 4) as u8;
                }
            }
        }
        mips.push(next);
        (mw, mh) = (nw, nh);
    }
    CookedTexture { width: w as u32, height: h as u32, format: Format::Rgba8, srgb: true, repeat: [false, false], mips }
}

#[derive(Clone, Copy, Default)]
struct Glyph {
    /// Atlas rectangle in texels: x, y, width, height.
    rect: [f32; 4],
    /// Pen offset of the rectangle's top left, and the advance, in texels.
    plane: [f32; 2],
    advance: f32,
    image: usize,
    present: bool,
}

struct Atlas {
    mat: String,
    scale: [f32; 2],
    pad: f32,
    tex: Option<Option<Texture>>,
}

/// One `.font`, printable ASCII.
pub struct Font {
    glyphs: Vec<Glyph>,
    atlases: Vec<Atlas>,
    pub vert_span: f32,
    pub ascent: f32,
    pub scale: f32,
    /// Decoded region of each glyph, with the texel its top left stands for.
    cache: HashMap<u8, (Pic, i32, i32)>,
}

impl Font {
    fn parse(vfs: &Vfs, path: &str) -> Option<Font> {
        let text = String::from_utf8_lossy(&vfs.read(path).ok()?).into_owned();
        let number = |s: &str| -> Option<f32> { s.split('#').next()?.trim().parse().ok() };
        let mut f = Font { glyphs: vec![Glyph::default(); 224], atlases: Vec::new(), vert_span: 20.0, ascent: 0.0, scale: 1.0, cache: HashMap::new() };
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("vert_span:") {
                f.vert_span = number(v).unwrap_or(f.vert_span);
            } else if let Some(v) = line.strip_prefix("# Max pixels 'above the line':") {
                f.ascent = number(v).unwrap_or(0.0);
            } else if let Some(v) = line.strip_prefix("default_scale:") {
                f.scale = number(v).unwrap_or(1.0);
            } else if let Some(v) = line.strip_prefix("image:") {
                let p: Vec<&str> = v.split(',').map(str::trim).collect();
                if p.len() >= 6 {
                    f.atlases.push(Atlas { mat: p[0].to_string(), scale: [number(p[3]).unwrap_or(1.0), number(p[4]).unwrap_or(1.0)], pad: number(p[5]).unwrap_or(0.0), tex: None });
                }
            } else if let Some(v) = line.strip_prefix('x') {
                let p: Vec<&str> = v.split(',').map(str::trim).collect();
                if p.len() < 9 {
                    continue;
                }
                let Ok(code) = u32::from_str_radix(p[0], 16) else { continue };
                if !(32..256).contains(&code) {
                    continue;
                }
                let n = |i: usize| number(p[i]).unwrap_or(0.0);
                let image = n(8) as usize;
                let Some(a) = f.atlases.get(image) else { continue };
                f.glyphs[code as usize - 32] = Glyph { rect: [n(1), n(2), n(3), n(4)], plane: [n(5), n(6)], advance: n(7) * a.scale[0], image, present: true };
            }
        }
        if f.ascent <= 0.0 || f.ascent > f.vert_span {
            f.ascent = f.vert_span * 0.8;
        }
        f.glyphs.iter().any(|g| g.present).then_some(f)
    }

    fn glyph(&self, c: char) -> Glyph {
        self.glyphs[self.code(c) - 32]
    }

    /// The code of the glyph drawn for `c`: itself when the font has it (Latin-1), else `?`.
    fn code(&self, c: char) -> usize {
        if (32..256).contains(&(c as u32)) && self.glyphs[c as usize - 32].present { c as usize } else { 63 }
    }

    pub fn width(&self, px: f32, s: &str) -> f32 {
        s.chars().map(|c| self.glyph(c).advance).sum::<f32>() * px
    }

    /// Draws `s` with the top of its line at `y`; returns the x where it ends.
    #[allow(clippy::too_many_arguments)]
    fn draw(&mut self, vfs: &Vfs, canvas: &mut Canvas, x: f32, y: f32, px: f32, py: f32, color: [u8; 4], s: &str) -> f32 {
        let mut pen = x;
        for c in s.chars() {
            let g = self.glyph(c);
            if g.present && g.rect[2] > 0.0 && g.rect[3] > 0.0 {
                self.blit(vfs, canvas, g, self.code(c) as u8, pen, y, px, py, color);
            }
            pen += g.advance * px;
        }
        pen
    }

    #[allow(clippy::too_many_arguments)]
    fn blit(&mut self, vfs: &Vfs, canvas: &mut Canvas, g: Glyph, code: u8, pen: f32, y: f32, px: f32, py: f32, color: [u8; 4]) {
        let a = &mut self.atlases[g.image];
        let sx = a.scale[0];
        let sy = a.scale[1];
        let pad = a.pad;
        if a.tex.is_none() {
            let loaded = (|| {
                let text = String::from_utf8_lossy(&vfs.read(&a.mat).ok()?).into_owned();
                let source = text.split("source").nth(1)?.split('"').nth(1)?;
                let tobj = if source.starts_with('/') { source.to_string() } else { format!("{}/{source}", a.mat.rsplit_once('/').map_or("", |(d, _)| d)) };
                vfs.texture(&tobj, 8192).ok()
            })();
            a.tex = Some(loaded);
        }
        let Some(Some(tex)) = a.tex.as_ref() else { return };
        let (ax0, ay0, aw, ah) = (g.rect[0] - pad, g.rect[1] - pad, g.rect[2] + 2.0 * pad, g.rect[3] + 2.0 * pad);
        let entry = self.cache.entry(code).or_insert_with(|| {
            let (rx, ry) = (ax0.floor() as i32 - 1, ay0.floor() as i32 - 1);
            (decode_region(tex, rx, ry, (ax0 + aw).ceil() as i32 + 1, (ay0 + ah).ceil() as i32 + 1), rx, ry)
        });
        let (pic, rx, ry) = (&entry.0, entry.1, entry.2);
        if pic.w == 0 || pic.h == 0 {
            return;
        }
        // Destination rectangle of the padded atlas rectangle, canvas pixels.
        let (gx, gy, gw, gh) = (pen + (g.plane[0] - pad) * sx * px, y + (g.plane[1] - pad) * sy * py, aw * sx * px, ah * sy * py);
        let range = (pad * (gw / aw)).max(1.0);
        let (x0, y0) = (gx.floor().max(0.0) as usize, gy.floor().max(0.0) as usize);
        let (x1, y1) = (((gx + gw).ceil().max(0.0) as usize).min(canvas.w), ((gy + gh).ceil().max(0.0) as usize).min(canvas.h));
        let col = [f32::from(color[0]) / 255.0, f32::from(color[1]) / 255.0, f32::from(color[2]) / 255.0];
        let alpha = f32::from(color[3]) / 255.0;
        for yy in y0..y1 {
            for xx in x0..x1 {
                let (u, v) = ((xx as f32 + 0.5 - gx) / gw, (yy as f32 + 0.5 - gy) / gh);
                if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                    continue;
                }
                let s = sample(pic, ax0 + u * aw - 0.5 - rx as f32, ay0 + v * ah - 0.5 - ry as f32);
                let m = s[0].min(s[1]).max(s[0].max(s[1]).min(s[2]));
                let cover = ((m - 0.5) * range + 0.5).clamp(0.0, 1.0);
                if cover > 0.0 {
                    canvas.over(xx, yy, col, cover * alpha);
                }
            }
        }
    }
}

// ---- markup --------------------------------------------------------------------

const MAX_LINES: usize = 6;

#[derive(Clone, Copy, Default)]
struct Lines {
    w: [f32; MAX_LINES],
    h: [f32; MAX_LINES],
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
}

#[derive(Clone, Copy)]
enum Dim {
    Natural,
    Units(f32),
    Stretch,
}

#[derive(Clone, Copy)]
enum Crop {
    None,
    Fraction(f32),
    Texels(f32),
}

enum Op {
    Align(Option<Side>, Option<Side>),
    Font(Option<usize>, f32, f32),
    FontEnd,
    Color([u8; 4]),
    Text(String),
    Img { pic: usize, w: Dim, h: Dim, color: Option<[u8; 4]>, crop: [Crop; 4] },
    Br,
    Ret,
    Offset(f32, f32),
}

/// Fonts and pictures read so far, and the painter that uses them.
#[derive(Default)]
pub struct Ui {
    fonts: Vec<Font>,
    font_at: HashMap<String, Option<usize>>,
    pics: Vec<Pic>,
    pic_at: HashMap<String, Option<usize>>,
}

/// `AABBGGRR` hex (the game's order) to `[r, g, b, a]`.
fn color(s: &str) -> Option<[u8; 4]> {
    crate::ui::hex_color(s)
}

impl Ui {
    fn font(&mut self, vfs: &Vfs, path: &str) -> Option<usize> {
        if let Some(k) = self.font_at.get(path) {
            return *k;
        }
        let at = Font::parse(vfs, path).map(|f| {
            self.fonts.push(f);
            self.fonts.len() - 1
        });
        self.font_at.insert(path.to_string(), at);
        at
    }

    /// A picture by its `.mat` path (loaded once).
    pub fn pic(&mut self, vfs: &Vfs, mat: &str) -> Option<usize> {
        if let Some(k) = self.pic_at.get(mat) {
            return *k;
        }
        let at = load_pic(vfs, mat).map(|p| {
            self.pics.push(p);
            self.pics.len() - 1
        });
        self.pic_at.insert(mat.to_string(), at);
        at
    }

    pub fn pic_ref(&self, i: usize) -> &Pic {
        &self.pics[i]
    }

    /// Draws one line of plain text with the font file `path`, top of the line at `y`.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&mut self, vfs: &Vfs, canvas: &mut Canvas, path: &str, x: f32, y: f32, px: f32, color: [u8; 4], s: &str) -> f32 {
        match self.font(vfs, path) {
            Some(f) => self.fonts[f].draw(vfs, canvas, x, y, px, px, color, s),
            None => x,
        }
    }

    pub fn text_width(&mut self, vfs: &Vfs, path: &str, px: f32, s: &str) -> f32 {
        self.font(vfs, path).map_or(0.0, |f| self.fonts[f].width(px, s))
    }

    pub fn font_info(&mut self, vfs: &Vfs, path: &str) -> Option<(f32, f32)> {
        self.font(vfs, path).map(|f| (self.fonts[f].vert_span, self.fonts[f].ascent))
    }

    fn compile(&mut self, vfs: &Vfs, src: &str) -> Vec<Op> {
        let mut ops = Vec::new();
        let mut rest = src;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix('<')
                && let Some(end) = after.find('>')
            {
                self.tag(vfs, &after[..end], &mut ops);
                rest = &after[end + 1..];
                continue;
            }
            let first = rest.chars().next().map_or(1, char::len_utf8);
            let end = rest[first..].find('<').map_or(rest.len(), |i| i + first);
            let text = rest[..end].replace(['\n', '\r', '\t'], "");
            if !text.is_empty() {
                ops.push(Op::Text(text));
            }
            rest = &rest[end..];
        }
        ops
    }

    fn tag(&mut self, vfs: &Vfs, tag: &str, ops: &mut Vec<Op>) {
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
                ops.push(Op::Align(h, v));
            }
            "font" => {
                let font = get("face").and_then(|p| self.font(vfs, p));
                let scale = |k: &str| get(k).and_then(|v| v.parse().ok()).unwrap_or(1.0);
                ops.push(Op::Font(font, scale("xscale"), scale("yscale")));
            }
            "/font" => ops.push(Op::FontEnd),
            "color" => {
                if let Some(c) = get("value").and_then(color) {
                    ops.push(Op::Color(c));
                }
            }
            "br" => ops.push(Op::Br),
            "ret" => ops.push(Op::Ret),
            "offset" => {
                let n = |k: &str| get(k).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                ops.push(Op::Offset(n("hshift"), n("vshift")));
            }
            "img" => {
                let Some(pic) = get("src").and_then(|p| self.pic(vfs, p)) else { return };
                let dim = |k: &str, stretch: &str| -> Dim {
                    if get(stretch) == Some("stretch") {
                        return Dim::Stretch;
                    }
                    get(k).and_then(|v| v.parse::<f32>().ok()).map_or(Dim::Natural, Dim::Units)
                };
                let crop = |k: &str| match get(k) {
                    None => Crop::None,
                    Some(v) => match v.strip_prefix('p') {
                        Some(px) => px.parse().map_or(Crop::None, Crop::Texels),
                        None => v.parse().map_or(Crop::None, Crop::Fraction),
                    },
                };
                ops.push(Op::Img { pic, w: dim("width", "xscale"), h: dim("height", "yscale"), color: get("color").and_then(color), crop: [crop("left"), crop("right"), crop("top"), crop("bottom")] });
            }
            _ => {}
        }
    }

    /// Paints markup `src` (arguments `%0`, `%1` already put in) into `rect` (x, y, width, height
    /// in canvas pixels), `u` canvas pixels per design unit.
    pub fn markup(&mut self, vfs: &Vfs, canvas: &mut Canvas, src: &str, rect: [f32; 4], u: f32) {
        let ops = self.compile(vfs, src);
        let mut state = State { font: None, sx: 1.0, sy: 1.0, color: [255; 4], color_set: false, h: Side::Start, v: Side::Start };
        let mut start = 0;
        while start <= ops.len() {
            let end = ops[start..].iter().position(|op| matches!(op, Op::Ret)).map_or(ops.len(), |i| start + i);
            let layer = &ops[start..end];
            let mut lines = Lines::default();
            let mut probe = state;
            self.run(vfs, None, layer, rect, u, &mut probe, &mut lines);
            self.run(vfs, Some(canvas), layer, rect, u, &mut state, &mut lines);
            start = end + 1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run(&mut self, vfs: &Vfs, mut canvas: Option<&mut Canvas>, ops: &[Op], rect: [f32; 4], u: f32, st: &mut State, lines: &mut Lines) {
        let drawing = canvas.is_some();
        let last = lines.n.max(1) - 1;
        let total: f32 = lines.adv[..last].iter().sum::<f32>() + lines.h[last];
        let top = |v: Side| match v {
            Side::Start => rect[1],
            Side::Center => rect[1] + (rect[3] - total) * 0.5,
            Side::End => rect[1] + rect[3] - total,
        };
        let left = |h: Side, width: f32| match h {
            Side::Start => rect[0],
            Side::Center => rect[0] + (rect[2] - width) * 0.5,
            Side::End => rect[0] + rect[2] - width,
        };
        let (mut line, mut x, mut y, mut started) = (0usize, 0.0f32, 0.0f32, false);
        let (mut shift_x, mut shift_y) = (0.0f32, 0.0f32);
        if !drawing {
            *lines = Lines::default();
        }
        for op in ops {
            if drawing && !started && matches!(op, Op::Text(_) | Op::Img { .. }) {
                if line == 0 {
                    y = top(st.v);
                }
                x = left(st.h, lines.w[line.min(MAX_LINES - 1)]);
                started = true;
            }
            match op {
                Op::Align(h, v) => {
                    st.h = h.unwrap_or(st.h);
                    st.v = v.unwrap_or(st.v);
                }
                Op::Font(f, sx, sy) => (st.font, st.sx, st.sy) = (f.or(st.font), *sx, *sy),
                Op::FontEnd => (st.sx, st.sy) = (1.0, 1.0),
                Op::Color(c) => (st.color, st.color_set) = (*c, true),
                Op::Offset(h, v) => {
                    shift_x += h * u;
                    shift_y += v * u;
                    if !drawing {
                        lines.w[line.min(MAX_LINES - 1)] += h * u;
                    }
                }
                Op::Br => {
                    if !drawing {
                        let l = line.min(MAX_LINES - 1);
                        if lines.h[l] == 0.0 {
                            lines.h[l] = st.font.map_or(0.0, |f| self.fonts[f].vert_span * self.fonts[f].scale * st.sy * u);
                        }
                        lines.adv[l] = lines.h[l] * st.font.map_or(1.0, |f| self.fonts[f].ascent / self.fonts[f].vert_span);
                    } else {
                        y += lines.adv[line.min(MAX_LINES - 1)];
                    }
                    line += 1;
                    started = false;
                    shift_x = 0.0;
                }
                Op::Ret => {}
                Op::Text(s) => {
                    let Some(fi) = st.font else { continue };
                    let (px, py) = (self.fonts[fi].scale * st.sx * u, self.fonts[fi].scale * st.sy * u);
                    let height = self.fonts[fi].vert_span * py;
                    let l = line.min(MAX_LINES - 1);
                    match canvas.as_deref_mut() {
                        None => lines.w[l] += self.fonts[fi].width(px, s),
                        Some(c) => {
                            let ty = y + shift_y + (lines.h[l] - height) * 0.5;
                            x = self.fonts[fi].draw(vfs, c, (x + shift_x).round() - shift_x, ty.round(), px, py, st.color, s);
                        }
                    }
                    if !drawing {
                        lines.h[l] = lines.h[l].max(height);
                        lines.n = lines.n.max(l + 1);
                    }
                }
                Op::Img { pic, w, h, color, crop } => {
                    let p = &self.pics[*pic];
                    let (tw, th) = (p.w as f32, p.h as f32);
                    let frac = |c: Crop, texels: f32, default: f32| match c {
                        Crop::None => default,
                        Crop::Texels(v) => v / texels,
                        Crop::Fraction(v) => v,
                    };
                    let uv = [frac(crop[0], tw, 0.0), frac(crop[2], th, 0.0), frac(crop[1], tw, 1.0), frac(crop[3], th, 1.0)];
                    let size = |d: Dim, natural: f32, span: f32, room: f32| match d {
                        Dim::Stretch => room,
                        Dim::Units(v) => v * u,
                        Dim::Natural => natural * span.abs() * u,
                    };
                    let width = size(*w, tw, uv[2] - uv[0], rect[2]);
                    let height = size(*h, th, uv[3] - uv[1], rect[3]);
                    let l = line.min(MAX_LINES - 1);
                    match canvas.as_deref_mut() {
                        None => {
                            lines.w[l] += width;
                            lines.h[l] = lines.h[l].max(height);
                            lines.n = lines.n.max(l + 1);
                        }
                        Some(c) => {
                            let iy = y + shift_y + (lines.h[l] - height) * 0.5;
                            let tint = color.or(st.color_set.then_some(st.color)).unwrap_or([255; 4]);
                            c.pic(&self.pics[*pic], [x + shift_x, iy, width, height], uv, tint);
                            x += width;
                        }
                    }
                }
            }
        }
    }
}

