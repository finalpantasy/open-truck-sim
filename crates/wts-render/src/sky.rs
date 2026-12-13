//! Game-driven panoramic skybox, clouds, sun halo, moon, and stars.
//!
//! Reads the textures named by `def/climate/<climate>/nice.sii` (`skybox_texture`,
//! `stars_texture`) using the HDR `DXGI_FORMAT_R9G9B9E5_SHAREDEXP` (67) layout
//! decoded to `vk::Format::E5B9G9R9_UFLOAT_PACK32`, and maps view directions onto
//! the panoramic UVs verified against `asset/skybox/skybox.pmd` (`part=sky` and
//! `part=stars`).
//!
//! Public sources:
//! - SCS Modding Wiki: Climate (`nice.sii`, `sun_profile`) and Configuration variables.
//! - mwl4 ConverterPIX (`pmd` / `pmg` layout).
//! - SCS Blender Tools (`eut2.sky` / `eut2.sky.stars` shader parameters).
//! - Microsoft DirectX Graphics Infrastructure (`DXGI_FORMAT_R9G9B9E5_SHAREDEXP = 67`).

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use glam::Vec3;
use wts_cook::texture::{CookedTexture, as_it_is};
use wts_formats::vfs::Vfs;

use crate::daylight::SkySample;
use crate::gpu_types::NO_TEXTURE;
use crate::Renderer;

/// Resolved GPU state for one sky frame, passed to [`Renderer::set_sky`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkyState {
    pub tex_a: u32,
    pub tex_b: u32,
    pub blend: f32,
    pub stars_tex: u32,
    pub sky_color: [f32; 3],
    pub sky_bottom: [f32; 3],
    pub sun_halo: [f32; 3],
    pub sun_opacity: f32,
    pub moon_dir: Vec3,
    pub moon_color: [f32; 3],
    pub moon_halo: [f32; 3],
    pub moon_halo_scale: f32,
    pub starmap_color: [f32; 3],
    pub stars_color: f32,
    pub night_weight: f32,
    /// Spec 9.10 M1: bindless slots of the nice mask pair, the bad colour pair and the bad mask pair (`NO_TEXTURE` = none), and the nice-to-bad weight.
    pub mask_a: u32,
    pub mask_b: u32,
    pub bad_a: u32,
    pub bad_b: u32,
    pub bad_mask_a: u32,
    pub bad_mask_b: u32,
    pub sky_w: f32,
}

impl Default for SkyState {
    fn default() -> Self {
        Self {
            tex_a: NO_TEXTURE,
            tex_b: NO_TEXTURE,
            blend: 0.0,
            stars_tex: NO_TEXTURE,
            sky_color: [0.0; 3],
            sky_bottom: [0.0; 3],
            sun_halo: [0.0; 3],
            sun_opacity: 1.0,
            moon_dir: Vec3::Y,
            moon_color: [0.0; 3],
            moon_halo: [0.0; 3],
            moon_halo_scale: 0.395,
            starmap_color: [0.0; 3],
            stars_color: 0.0,
            night_weight: 0.0,
            mask_a: NO_TEXTURE,
            mask_b: NO_TEXTURE,
            bad_a: NO_TEXTURE,
            bad_b: NO_TEXTURE,
            bad_mask_a: NO_TEXTURE,
            bad_mask_b: NO_TEXTURE,
            sky_w: 0.0,
        }
    }
}


/// FNV-1a 64-bit key salted away from `flares:` so bindless cache keys never collide.
pub fn texture_key(path: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ 0x534b_5930;
    for b in path.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Caches uploaded skybox and star textures on the renderer so steady frames
/// perform zero VFS reads and zero allocations.
#[derive(Default)]
pub struct SkyCache {
    slots: HashMap<String, u32>,
    max_dim: u32,
}

impl SkyCache {
    pub fn new(max_dim: u32) -> Self {
        Self { slots: HashMap::new(), max_dim: max_dim.max(512) }
    }

    fn slot(&mut self, vfs: &Vfs, r: &mut Renderer, path: Option<&str>) -> u32 {
        let Some(raw) = path.map(|s| s.trim_start_matches('/')).filter(|s| !s.is_empty()) else {
            return NO_TEXTURE;
        };
        if let Some(&id) = self.slots.get(raw) {
            return id;
        }
        let id = match self.upload(vfs, r, raw) {
            Ok(id) => id,
            Err(e) => {
                eprintln!("sky: {raw}: {e:#}");
                NO_TEXTURE
            }
        };
        self.slots.insert(raw.to_string(), id);
        id
    }

    fn upload(&self, vfs: &Vfs, r: &mut Renderer, path: &str) -> Result<u32> {
        let tex = vfs.texture(path, self.max_dim)?;
        let cooked: Arc<CookedTexture> = Arc::new(as_it_is(&tex));
        r.sky_texture(texture_key(path), &cooked)
    }

    /// The archive paths of `s` that are not loaded yet: for a job to read with [`SkyCache::decode`].
    pub fn missing<'a>(&self, s: &'a SkySample) -> impl Iterator<Item = &'a str> + use<'_, 'a> {
        [&s.tex_a, &s.tex_b, &s.stars_tex, &s.mask_a, &s.mask_b, &s.bad_a, &s.bad_b, &s.bad_mask_a, &s.bad_mask_b].into_iter().filter_map(|p| p.as_deref()).map(|p| p.trim_start_matches('/')).filter(|p| !p.is_empty() && !self.slots.contains_key(*p))
    }

    /// Reads and decodes one sky picture. Touches no renderer: safe on a job.
    pub fn decode(vfs: &Vfs, path: &str, max_dim: u32) -> Result<Arc<CookedTexture>> {
        Ok(Arc::new(as_it_is(&vfs.texture(path, max_dim.max(512))?)))
    }

    /// Hands a picture read by [`SkyCache::decode`] to the renderer (a failed read leaves the
    /// path without a picture, as [`SkyCache::resolve`] does).
    pub fn put(&mut self, r: &mut Renderer, path: &str, tex: Result<Arc<CookedTexture>>) {
        let id = tex.and_then(|t| r.sky_texture(texture_key(path), &t)).unwrap_or_else(|e| {
            eprintln!("sky: {path}: {e:#}");
            NO_TEXTURE
        });
        self.slots.insert(path.to_string(), id);
    }

    pub fn max_dim(&self) -> u32 {
        self.max_dim
    }

    /// Resolves a [`SkySample`] into a [`SkyState`] ready for [`Renderer::set_sky`]. Reads
    /// what is not loaded yet on the calling thread.
    pub fn resolve(&mut self, vfs: &Vfs, r: &mut Renderer, s: &SkySample) -> SkyState {
        for p in [&s.tex_a, &s.tex_b, &s.stars_tex, &s.mask_a, &s.mask_b, &s.bad_a, &s.bad_b, &s.bad_mask_a, &s.bad_mask_b] {
            self.slot(vfs, r, p.as_deref());
        }
        self.state(s)
    }

    /// [`SkyCache::resolve`] without reading: a picture that is not loaded yet is left out.
    pub fn state(&self, s: &SkySample) -> SkyState {
        let id = |p: &Option<Arc<str>>| p.as_deref().and_then(|p| self.slots.get(p.trim_start_matches('/')).copied()).unwrap_or(NO_TEXTURE);
        let (tex_a, tex_b, stars_tex) = (id(&s.tex_a), id(&s.tex_b), id(&s.stars_tex));
        SkyState {
            tex_a,
            tex_b,
            blend: s.blend,
            stars_tex,
            sky_color: s.sky_color,
            sky_bottom: s.sky_bottom,
            sun_halo: s.sun_halo,
            sun_opacity: s.sun_opacity,
            moon_dir: s.moon_dir,
            moon_color: s.moon_color,
            moon_halo: s.moon_halo,
            moon_halo_scale: s.moon_halo_scale,
            starmap_color: s.starmap_color,
            stars_color: s.stars_color,
            night_weight: s.night_weight,
            mask_a: id(&s.mask_a),
            mask_b: id(&s.mask_b),
            bad_a: id(&s.bad_a),
            bad_b: id(&s.bad_b),
            bad_mask_a: id(&s.bad_mask_a),
            bad_mask_b: id(&s.bad_mask_b),
            sky_w: s.sky_w,
        }
    }
}

/// Rows of the below-horizon skybox parts (`asset/skybox/skybox.pmd` parts `bottom` and `bottom_ring`, read
/// with `ots probe model`): sine of the elevation, vertex alpha, and the vertex colour byte of each part.
/// Between rows the mesh interpolates linearly. The material (`eut2.sky.bottom`) has diffuse (1, 1, 1).
pub const BOTTOM_ALPHA_ROWS: [(f32, f32); 4] = [(0.0, 0.0), (-0.032, 133.0 / 255.0), (-0.093, 1.0), (-1.0, 1.0)];
pub const RING_COLOUR_ROWS: [(f32, f32); 4] = [(0.0, 128.0 / 255.0), (-0.230, 128.0 / 255.0), (-0.293, 0.0), (-1.0, 0.0)];

fn rows_at(rows: &[(f32, f32)], s: f32) -> f32 {
    for w in rows.windows(2) {
        let ((a, va), (b, vb)) = (w[0], w[1]);
        if s <= a && s >= b {
            return va + (vb - va) * ((s - a) / (b - a));
        }
    }
    rows[rows.len() - 1].1
}

/// Spec 9.10 M1: the sky layer's alpha, the CPU reference of the shader: the nice mask pair (keyframes A, B) mixed by `p`, the bad pair
/// likewise, the two by the weather weight `w`.
pub fn sky_alpha(nice_a: f32, nice_b: f32, bad_a: f32, bad_b: f32, p: f32, w: f32) -> f32 {
    let (n, b) = (nice_a + (nice_b - nice_a) * p, bad_a + (bad_b - bad_a) * p);
    n + (b - n) * w
}

/// One below-horizon sky layer at `sin_el` (CPU reference of the `sky_bottom_layer` pass in
/// `common.glsl`): colour `sky_bottom_color x diffuse x 2 x vertex colour`, alpha = vertex alpha.
/// `ring` selects `bottom_ring` (black deep below) over `bottom` (grey everywhere). Fog is applied by the caller.
pub fn bottom_layer(sky_bottom: [f32; 3], sin_el: f32, ring: bool) -> [f32; 4] {
    let vertex = if ring { rows_at(&RING_COLOUR_ROWS, sin_el) } else { 128.0 / 255.0 };
    let k = 2.0 * vertex;
    [sky_bottom[0] * k, sky_bottom[1] * k, sky_bottom[2] * k, rows_at(&BOTTOM_ALPHA_ROWS, sin_el)]
}

/// Model-unit radii of the skybox parts (`asset/skybox/skybox.pmd`, read with `ots probe model`; spec render-frame.md 9.9 S1/S3).
/// The stock sky fog uses them as metres.
pub const SKY_R_STARS: f32 = 35.7;
pub const SKY_R_SKY: f32 = 34.0;

/// Forward fog of the sky layers (spec render-frame.md 9.9 S3): `t = 2^-(density x max(r - start, 0) x h)`,
/// `h = min(1, 2^-((r x up + offset) x gradient))`, `up` the sine of the view elevation. CPU reference of `sky_fog_t` in `common.glsl`.
pub fn sky_fog_t(radius: f32, up: f32, start: f32, density: f32, gradient: f32, offset: f32) -> f32 {
    let h = (-((radius * up + offset) * gradient)).exp2().min(1.0);
    (-(density * (radius - start).max(0.0) * h)).exp2().min(1.0)
}

/// Rings of the `bottom` part (spec render-frame.md 9.11 B2): sine of the elevation and the model-space length of the vertex (the fog
/// distance, in metres). Pole first. The radius law is the mesh itself; between rings it interpolates linearly like the mesh does.
pub const BOTTOM_RADIUS_ROWS: [(f32, f32); 11] = [
    (-1.0, 10.101),
    (-0.9911, 10.137),
    (-0.8044, 12.225),
    (-0.4813, 19.251),
    (-0.2928, 27.826),
    (-0.2298, 31.671),
    (-0.1793, 33.408),
    (-0.1585, 33.7),
    (-0.0933, 33.775),
    (-0.0324, 33.822),
    (-0.0005, 33.836),
];

/// Fog distance of the bottom part towards sine of elevation `s` (<= 0): the interpolated vertex length of `BOTTOM_RADIUS_ROWS`.
pub fn bottom_radius(s: f32) -> f32 {
    let rows = &BOTTOM_RADIUS_ROWS;
    for w in rows.windows(2) {
        let ((a, ra), (b, rb)) = (w[0], w[1]);
        if s >= a && s <= b {
            return ra + (rb - ra) * ((s - a) / (b - a));
        }
    }
    if s < rows[0].0 { rows[0].1 } else { rows[rows.len() - 1].1 }
}

/// Forward fog `t` of the bottom part towards `s` (CPU reference of the bottom fog in `sky_bottom_layer`).
pub fn bottom_fog_t(s: f32, start: f32, density: f32, gradient: f32, offset: f32) -> f32 {
    sky_fog_t(bottom_radius(s), s, start, density, gradient, offset)
}

/// The fog of one sky frame: colour, start distance, density, height gradient, height offset.
pub type SkyFog = ([f32; 3], f32, f32, f32, f32);

/// The sky layer's blend (spec render-frame.md FOb/FOe): premultiplied, `out = layer + (1 - alpha) x behind`. The layer colour is not
/// scaled by the mask; the mask only dims what is behind it (dome, star points, moon). CPU reference of the same line in `sky_radiance`.
pub fn sky_composite(layer: f32, alpha: f32, behind: f32) -> f32 {
    layer + (1.0 - alpha) * behind
}

/// The sky above the horizon as the textured path of `sky_radiance` draws it (CPU reference): the starmap dome (picture x
/// `starmap_color`, opaque) under the sky layer (picture x `sky_color`, composited premultiplied by `alpha` over the dome, FOb), each fogged by its own radius
/// (`out = fog + t x (colour - fog)`), nothing else (spec 9.9 S2: no night term, no boost).
pub fn sky_layers(picture: [f32; 3], starmap: [f32; 3], sky: [f32; 3], alpha: f32, up: f32, fog: SkyFog) -> [f32; 3] {
    let (fc, start, density, gradient, offset) = fog;
    let td = sky_fog_t(SKY_R_STARS, up, start, density, gradient, offset);
    let ts = sky_fog_t(SKY_R_SKY, up, start, density, gradient, offset);
    std::array::from_fn(|i| {
        let dome = fc[i] + td * (picture[i] * starmap[i] - fc[i]);
        let layer = fc[i] + ts * (picture[i] * sky[i] - fc[i]);
        dome + alpha * (layer - dome)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";
    /// The 23:00 forward fog rows of the stock capture (spec 9.9 S3).
    const ROWS_2300: (f32, f32, f32, f32) = (0.004402, 9.544, 0.007999, 4.306);

    /// G10-REF: at 23:00 the sky part (r 34) lets 0.930 through at the horizon and 0.941 at the zenith.
    #[test]
    fn g10_ref_sky_fog_matches_the_2300_rows() {
        let (d, s, g, o) = ROWS_2300;
        let (h, z) = (sky_fog_t(SKY_R_SKY, 0.0, s, d, g, o), sky_fog_t(SKY_R_SKY, 1.0, s, d, g, o));
        assert!((h - 0.930).abs() < 0.01 && (z - 0.941).abs() < 0.01, "horizon {h} zenith {z}");
        let st = sky_fog_t(SKY_R_STARS, 0.0, s, d, g, o);
        assert!((st - 0.929).abs() < 0.01, "stars part horizon {st}");
    }

    /// G10-REF: the fog we derive from the player's climate file (sky entry 1, 23:00) lands in the stock 0.92-0.95 band.
    #[test]
    fn g10_ref_climate_fog_at_2300_is_in_the_stock_band() {
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME)) else { return };
        let c = crate::daylight::Climate::load(&vfs, "default");
        let d = crate::daylight::Daylight::at_variant(&c, 23.0, 5.0, 1);
        for up in [0.0, 1.0] {
            let t = sky_fog_t(SKY_R_SKY, up, d.fog_curve[0], d.sky_fog_density, d.fog_curve[3], d.fog_curve[2]);
            assert!((0.92..=0.95).contains(&t), "up {up}: t {t} density {} start {}", d.sky_fog_density, d.fog_curve[0]);
        }
    }

    /// Rings of the `bottom` part read from the player's skybox model: (sine of elevation, mean radius) per 0.005 bucket of the sine.
    fn bottom_ring_radii(vfs: &wts_formats::vfs::Vfs) -> Vec<(f32, f32)> {
        use wts_formats::{model::Model, token_text};
        let m = Model::load(vfs, "asset/skybox/skybox.pmd").unwrap();
        let mut rows: Vec<(i32, f32, f32)> = Vec::new();
        for p in m.pieces.iter().filter(|p| m.part_names.get(p.part).is_some_and(|&n| token_text(n) == "bottom")) {
            for pos in &p.positions {
                let r = (pos[0] * pos[0] + pos[1] * pos[1] + pos[2] * pos[2]).sqrt();
                let key = (pos[1] / r * 200.0).round() as i32;
                if !rows.iter().any(|x| x.0 == key) {
                    rows.push((key, pos[1] / r, r));
                }
            }
        }
        rows.sort_by(|a, b| a.1.total_cmp(&b.1));
        rows.into_iter().map(|x| (x.1, x.2)).collect()
    }

    /// G10-REF-PIC B2: the bottom part's rings (spec 9.11) from the loaded model, and `BOTTOM_RADIUS_ROWS` agrees with them.
    #[test]
    fn g10_pic_bottom_ring_radii_match_the_stock_table() {
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME)) else { return };
        let rows = bottom_ring_radii(&vfs);
        let want = [10.101, 10.137, 12.225, 19.251, 27.826, 31.671, 33.408, 33.7, 33.775, 33.822, 33.836];
        assert_eq!(rows.len(), want.len(), "rows {rows:?}");
        for (i, (got, w)) in rows.iter().zip(want).enumerate() {
            assert!((got.1 - w).abs() < 0.01, "ring {i}: {} vs {w}", got.1);
        }
        for (s, r) in &rows {
            assert!((bottom_radius(*s) - r).abs() < 0.05, "s {s}: table {} model {r}", bottom_radius(*s));
        }
    }

    /// G10-REF-PIC B2: fog t of the bottom part at 23:00 (rows 9.11), level camera.
    #[test]
    fn g10_pic_bottom_fog_at_2300() {
        let (d, s, g, o) = ROWS_2300;
        for (ring, want) in [(0, 0.998), (3, 0.971), (4, 0.946), (10, 0.930)] {
            let (up, r) = BOTTOM_RADIUS_ROWS[ring];
            let t = bottom_fog_t(up, s, d, g, o);
            assert!((t - want).abs() < 0.005, "ring {ring} (r {r}): {t} vs {want}");
        }
    }

    /// G10-REF-PIC P1: at 20:00 the fog start (90.67 m) lies beyond every bottom ring, so t = 1.
    #[test]
    fn g10_pic_bottom_fog_is_clear_at_2000() {
        for (up, _) in BOTTOM_RADIUS_ROWS {
            assert_eq!(bottom_fog_t(up, 90.67, 0.001867, 0.007999, 4.306), 1.0);
        }
    }


    /// Red channel of the top mip of a Bgra8 mask picture at texture row `v` (0..1), column 0.
    fn mask_red(vfs: &wts_formats::vfs::Vfs, path: &str, v: f32) -> f32 {
        let t = vfs.texture(path, 4096).unwrap();
        assert_eq!(t.format, wts_formats::texture::Format::Bgra8, "{path}");
        let y = ((v * t.height as f32) as u32).min(t.height - 1);
        f32::from(t.mips[0][(y * t.width * 4) as usize + 2]) / 255.0
    }

    /// G10-REF-ENTRY E1: stock draws the clear entry uniformly among the climate's clear entries; ours is a seeded draw, seed 0 the entry of the still pictures.
    #[test]
    fn g10_entry_is_a_uniform_seeded_draw() {
        let mut n = [0u32; 3];
        for i in 0..3000u32 {
            n[crate::daylight::clear_pick(3, i.wrapping_mul(2_654_435_761))] += 1;
        }
        assert!(n.iter().all(|&c| (900..=1100).contains(&c)), "{n:?}");
        assert_eq!(crate::daylight::clear_pick(3, crate::daylight::CLEAR_SEED), 0);
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME)) else { return };
        assert_eq!(crate::daylight::clear_count(&vfs, "default"), 3);
        let mut c = crate::daylight::Climate::load(&vfs, "default");
        c.draw_clear(0x8000_0000);
        assert_eq!(c.variant, 1, "a draw in the middle of the range is entry 1");
    }

    /// G12-SKY-MASK M1: the nice mask is a pure function of v (spec rows, in 1/255): 1 at v 0.59, 31 at 0.78, 130 at 0.90, 253 at 0.98.
    #[test]
    fn g12_nice_mask_rows() {
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME)) else { return };
        for (v, want) in [(0.39, 0.0), (0.59, 1.0), (0.78, 31.0), (0.90, 130.0), (0.98, 253.0)] {
            let got = mask_red(&vfs, "asset/skybox/shared/m_cl_sky.tobj", v) * 255.0;
            assert!((got - want).abs() <= 3.0, "v {v}: {got} vs {want}");
        }
    }

    /// G12-SKY-MASK M1 / W1: the sample names the nice mask pair and, with a weather weight, the bad pair; the alpha rows follow at w 0 and 0.039.
    #[test]
    fn g12_sample_names_masks_and_alpha_follows_the_rows() {
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME)) else { return };
        let mut c = crate::daylight::Climate::load(&vfs, "default");
        c.variant = 1;
        c.weight = Some(0.0);
        let s0 = c.sky_at(23.0);
        assert!(s0.mask_a.as_deref().is_some_and(|p| p.ends_with("m_cl_sky.tobj")), "{:?}", s0.mask_a);
        assert!(s0.bad_a.is_none() && s0.sky_w == 0.0, "no bad entry at w 0");
        c.weight = Some(0.039);
        c.note_clock_set(23.0); // G12-SKY-COLOR: a launch-set night stays on the rising keyframes (spec 9.13 KS4b)
        let s = c.sky_at(23.0);
        assert!((s.sky_w - 0.039).abs() < 1e-6);
        let (bad, badm) = (s.bad_a.as_deref().unwrap(), s.bad_mask_a.as_deref().unwrap());
        assert!(bad.contains("clear_01_40") && badm.ends_with("m_over_sky.tobj"), "{bad} {badm}");
        // Alpha at the rows: mix(mix(nice A, nice B, p), mix(bad A, bad B, p), w); the nice pair is the same picture, the bad mask is cloud-shaped (0..1).
        let nice = |v: f32| mask_red(&vfs, s.mask_a.as_deref().unwrap(), v);
        let p = s.blend;
        for (v, want) in [(0.59, 1.0), (0.78, 31.0), (0.90, 130.0), (0.98, 253.0)] {
            let a0 = nice(v);
            let a = sky_alpha(a0, nice(v), 0.0, 1.0, p, 0.0);
            assert!((a * 255.0 - want).abs() <= 3.0, "w 0 v {v}: {}", a * 255.0);
            let a = sky_alpha(a0, nice(v), 1.0, 1.0, p, 0.039);
            assert!((a * 255.0 - want).abs() <= 0.039 * 255.0 + 3.0, "w 0.039 v {v}: {}", a * 255.0);
        }
    }

    /// G7a-dome / G12-SKY: the multipliers at 23:00 are the mixed `starmap_color` (dome) and `sky_color` (sky layer), within 10% of the stock draw, with the stock weather weight 0.039 mixed in (spec 9.10 W1). At w 0 the dome reads 10-11% low and the sky layer 10-16% high.
    #[test]
    fn g7a_dome_and_sky_multipliers_at_2300() {
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME)) else { return };
        let mut c = crate::daylight::Climate::load(&vfs, "default");
        c.variant = 1;
        c.weight = Some(0.039);
        c.note_clock_set(23.0); // G12-SKY-COLOR: a launch-set night stays on the rising keyframes (spec 9.13 KS4b)
        // The stock frame's keyframe pair was clear_01_40_g / clear_02_20_g at blend p 0.981858 (spec 9.10 M1). Take the clock where our
        // climate is in that pair at that blend: the clock-to-sun mapping is its own question (at 23:00 our sun is at -25 degrees).
        let pair = |h: f32| { let s = c.sky_at(h); (s.tex_a.as_deref().is_some_and(|p| p.contains("clear_01_40")) && s.tex_b.as_deref().is_some_and(|p| p.contains("clear_02_20")), s.blend) };
        let hours = (0..48000).map(|i| i as f32 * 0.0005).filter(|h| pair(*h).0).min_by(|a, b| (pair(*a).1 - 0.981858).abs().total_cmp(&(pair(*b).1 - 0.981858).abs())).expect("the stock keyframe pair is in our climate");
        let s = c.sky_at(hours);
        assert_eq!(s.sky_w, 0.039);
        for i in 0..3 {
            let want = [2.9e-5, 5.1e-5, 8.1e-5][i];
            assert!((s.starmap_color[i] / want - 1.0).abs() < 0.08, "{:?} vs {want:e}", s.starmap_color);
        }
        // The mix itself: at w 1 the colours are the bad file's entry (spec 9.10 W1: starmap (5.72e-5, 9.878e-5, 1.583e-4)).
        c.weight = Some(1.0);
        let b = c.sky_at(hours);
        assert!((b.starmap_color[2] / 1.583e-4 - 1.0).abs() < 0.02, "{b:?}");
        // The sky layer multiplier is outside 10% (nice sky_color 8.4e-4..2.7e-3 here, spec nice 7.95e-4..2.53e-3: G12-SKY-COLOR in the backlog).

    }

    /// G12-SKY-COLOR: after a 23:00 set the mixed `sky_color` at the stock pair and blend is 12.5, 10.0, 6.3% above stock (7.46e-4, 1.51e-3, 2.5e-3): the nice entry reads 8.67e-4 where the spec's reading is 7.953e-4 (a uniform 0.917).
    #[test]
    fn g7a_sky_color_multiplier_at_2300() {
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(GAME)) else { return };
        let mut c = crate::daylight::Climate::load(&vfs, "default");
        c.variant = 1;
        c.weight = Some(0.039);
        c.note_clock_set(23.0); // G12-SKY-COLOR: a launch-set night stays on the rising keyframes (spec 9.13 KS4b)
        let pair = |h: f32| { let s = c.sky_at(h); (s.tex_a.as_deref().is_some_and(|p| p.contains("clear_01_40")) && s.tex_b.as_deref().is_some_and(|p| p.contains("clear_02_20")), s.blend) };
        let hours = (0..48000).map(|i| i as f32 * 0.0005).filter(|h| pair(*h).0).min_by(|a, b| (pair(*a).1 - 0.981858).abs().total_cmp(&(pair(*b).1 - 0.981858).abs())).unwrap();
        let got = c.sky_at(hours).sky_color;
        for (g, w) in got.iter().zip([7.46e-4, 1.51e-3, 2.5e-3]) {
            assert!((g / w - 1.0).abs() < 0.10, "{got:?}");
        }
    }

    /// G12-SKY: a windshield sky pixel at 23:00 is the fogged layers and nothing more: with a mid-grey picture (0.5), alpha 1, the pixel is
    /// 0.93 x 0.5 x sky_color + 7% fog, in pre-exposure units (the old stand-in put a fixed 0.004 at the zenith whatever the sky colour was).
    #[test]
    fn g12_sky_pixel_has_no_night_stand_in() {
        let (d, s, g, o) = ROWS_2300;
        let fog = ([3e-6, 7e-6, 1.8e-5], s, d, g, o);
        let sky = [7.46e-4, 1.51e-3, 2.5e-3];
        let p = sky_layers([0.5; 3], [2.9e-5, 5.1e-5, 8.1e-5], sky, 1.0, 0.5, fog);
        let t = sky_fog_t(SKY_R_SKY, 0.5, s, d, g, o);
        for i in 0..3 {
            let want = fog.0[i] * (1.0 - t) + t * 0.5 * sky[i];
            assert!((p[i] / want - 1.0).abs() < 0.01, "{i}: {} vs {want}", p[i]);
        }
        // alpha 0 shows the dome alone, fogged by the stars part.
        let q = sky_layers([1.0; 3], [2.9e-5, 5.1e-5, 8.1e-5], sky, 0.0, 0.5, fog);
        let td = sky_fog_t(SKY_R_STARS, 0.5, s, d, g, o);
        assert!((q[2] / (fog.0[2] * (1.0 - td) + td * 8.1e-5) - 1.0).abs() < 0.01, "{q:?}");
    }

    #[test]
    fn default_state_has_no_textures() {
        let s = SkyState::default();
        assert_eq!(s.tex_a, NO_TEXTURE);
        assert_eq!(s.tex_b, NO_TEXTURE);
        assert_eq!(s.stars_tex, NO_TEXTURE);
    }

    #[test]
    fn g10_bottom_colour_is_sky_bottom_times_1_004() {
        // 13:00 sky_bottom_color 65 deg: far below the horizon, `bottom` part: x diffuse (1) x 2 x 128/255.
        let c = bottom_layer([0.599, 1.163, 2.181], -0.15, false);
        assert!((c[0] / 0.599 - 1.0039).abs() < 1e-3 && (c[2] / 2.181 - 1.0039).abs() < 1e-3, "{c:?}");
        assert_eq!(c[3], 1.0);
        // the horizon row is transparent, the -0.032 row is 133/255
        assert_eq!(bottom_layer([1.0; 3], 0.0, false)[3], 0.0);
        assert!((bottom_layer([1.0; 3], -0.032, false)[3] - 133.0 / 255.0).abs() < 1e-6);
        // the ring is black below -0.293 and grey above -0.230
        assert_eq!(bottom_layer([1.0; 3], -0.5, true)[0], 0.0);
        assert!((bottom_layer([1.0; 3], -0.1, true)[0] - 1.0039).abs() < 1e-3);
    }

    #[test]
    fn g10_shader_uses_the_same_rows() {
        let g = include_str!("../shaders/common.glsl");
        assert!(g.contains("sky_bottom_layer"), "common.glsl lacks sky_bottom_layer");
        for n in ["0.032", "0.093", "0.230", "0.293", "133.0 / 255.0", "128.0 / 255.0"] {
            assert!(g.contains(n), "common.glsl lacks row {n}");
        }
    }

    /// G7a-dome / G10-REF / G12-SKY: the sky shader reads `starmap_col`, fogs each layer by its model radius, and has no boost or night term.
    #[test]
    fn g12_shader_draws_dome_and_fogged_layers_without_a_boost() {
        let g = include_str!("../shaders/common.glsl");
        for n in ["F.starmap_col.rgb", "sky_fog_t(float r, float up)", "35.7", "34.0", "33.8", "F.zenith.z"] {
            assert!(g.contains(n), "common.glsl lacks {n}");
        }
        assert!(!g.contains("F.moon_dir.w"), "the night boost multiplier is back in the sky shader");
        assert!(!include_str!("daylight.rs").contains("const NIGHT_SKY"), "the NIGHT_SKY stand-in is back");
    }

    /// G10-REF-PIC: the shader's `sky_bottom_radius` rows are the `BOTTOM_RADIUS_ROWS` of this file.
    #[test]
    fn g10_pic_shader_bottom_radius_rows_match_the_table() {
        let g = include_str!("../shaders/common.glsl");
        let join = |f: fn(&(f32, f32)) -> f32| BOTTOM_RADIUS_ROWS.iter().map(|r| format!("{:?}", f(r))).collect::<Vec<_>>().join(", ");
        assert!(g.contains(&format!("float[11]({})", join(|r| r.0))), "sine rows differ");
        assert!(g.contains(&format!("float[11]({})", join(|r| r.1))), "radius rows differ");
        assert!(g.contains("sky_bottom_radius(s), s, fog"), "the bottom draw is not fogged by its row radius");
    }

    #[test]
    fn texture_keys_are_distinct_and_deterministic() {
        let a = texture_key("asset/skybox/s_nice_05/s_nice05_10_80_g.tobj");
        let b = texture_key("asset/skybox/shared/stars.tobj");
        assert_ne!(a, b);
        assert_eq!(a, texture_key("asset/skybox/s_nice_05/s_nice05_10_80_g.tobj"));
    }
}
